//! A video's or audio file's sound as the model takes it: 16 kHz mono f32
//! (docs/local-transcripts.md, "Engines"). Symphonia in pure Rust for what
//! it decodes (MP4/MOV/M4A with AAC or ALAC, MKV/WebM with Vorbis, MP3,
//! WAV, FLAC, Ogg Vorbis, AIFF, CAF); ffmpeg, when it's on PATH, for the
//! rest (Opus in WebM, AC-3...).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub const SAMPLE_RATE: u32 = 16_000;
/// The longest file transcribed (2 hours).
pub const MAX_SECONDS: f64 = 2.0 * 3600.0;

#[derive(Debug, PartialEq)]
pub enum AudioError {
    /// No sound in it, or nothing here can read it.
    Unreadable(String),
    /// Longer than 2 hours.
    TooLong,
    Cancelled,
}

/// The samples, decoded with Symphonia, else with ffmpeg.
pub fn decode(path: &Path, cancel: &AtomicBool) -> Result<Vec<f32>, AudioError> {
    match decode_with_symphonia(path, cancel) {
        Ok(samples) => Ok(samples),
        Err(AudioError::Unreadable(reason)) => match ffmpeg() {
            Some(ffmpeg) => decode_with_ffmpeg(&ffmpeg, path, cancel),
            None => Err(AudioError::Unreadable(reason)),
        },
        Err(other) => Err(other),
    }
}

fn decode_with_symphonia(path: &Path, cancel: &AtomicBool) -> Result<Vec<f32>, AudioError> {
    use symphonia::core::codecs::audio::AudioDecoderOptions;
    use symphonia::core::errors::Error;
    use symphonia::core::formats::probe::Hint;
    use symphonia::core::formats::{FormatOptions, TrackType};
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;

    let unreadable = |error: &dyn std::fmt::Display| AudioError::Unreadable(error.to_string());
    let file = std::fs::File::open(path).map_err(|error| unreadable(&error))?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|extension| extension.to_str()) {
        hint.with_extension(extension);
    }
    let mut format = symphonia::default::get_probe()
        .probe(&hint, stream, FormatOptions::default(), MetadataOptions::default())
        .map_err(|error| unreadable(&error))?;
    let track = format.default_track(TrackType::Audio).ok_or_else(|| AudioError::Unreadable("no sound".into()))?;
    let params = track.codec_params.as_ref().and_then(|params| params.audio()).ok_or_else(|| AudioError::Unreadable("no sound".into()))?.clone();
    let duration = track.time_base.zip(track.duration).and_then(|(base, duration)| base.calc_duration(duration)).map(|time| time.as_secs_f64());
    if duration.is_some_and(|seconds| seconds > MAX_SECONDS) {
        return Err(AudioError::TooLong);
    }
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs().make_audio_decoder(&params, &AudioDecoderOptions::default()).map_err(|error| unreadable(&error))?;
    let mut rate = params.sample_rate.unwrap_or(0);
    let mut mono: Vec<f32> = Vec::new();
    let mut interleaved: Vec<f32> = Vec::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(AudioError::Cancelled);
        }
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            // A chained stream (Ogg): what came before is the sound.
            Err(Error::ResetRequired) => break,
            Err(Error::IoError(error)) if error.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(error) => return Err(unreadable(&error)),
        };
        if packet.track_id != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            Err(Error::IoError(_) | Error::DecodeError(_)) => continue,
            Err(error) => return Err(unreadable(&error)),
        };
        let channels = decoded.spec().channels().count().max(1);
        if rate == 0 {
            rate = decoded.spec().rate();
        }
        decoded.copy_to_vec_interleaved(&mut interleaved);
        mono.extend(interleaved.chunks(channels).map(|frame| frame.iter().sum::<f32>() / channels as f32));
        if rate > 0 && mono.len() as f64 / f64::from(rate) > MAX_SECONDS {
            return Err(AudioError::TooLong);
        }
    }
    if mono.is_empty() || rate == 0 {
        return Err(AudioError::Unreadable("no sound".into()));
    }
    Ok(resample(&mono, rate, SAMPLE_RATE))
}

/// ffmpeg on PATH, if there is one.
pub fn ffmpeg() -> Option<PathBuf> {
    let name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    std::env::var_os("PATH").and_then(|paths| std::env::split_paths(&paths).map(|folder| folder.join(name)).find(|path| path.is_file()))
}

fn decode_with_ffmpeg(ffmpeg: &Path, path: &Path, cancel: &AtomicBool) -> Result<Vec<f32>, AudioError> {
    use std::io::Read;
    #[cfg(target_os = "linux")]
    let mut command = crate::linux::host_command(ffmpeg);
    #[cfg(not(target_os = "linux"))]
    let mut command = std::process::Command::new(ffmpeg);
    command
        .args(["-nostdin", "-v", "error", "-i"])
        .arg(path)
        .args(["-vn", "-ac", "1", "-ar", "16000", "-t", "7200", "-f", "f32le", "-"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: no console flashes up.
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().map_err(|error| AudioError::Unreadable(error.to_string()))?;
    let mut stdout = child.stdout.take().ok_or_else(|| AudioError::Unreadable("ffmpeg".into()))?;
    let mut bytes = Vec::new();
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(AudioError::Cancelled);
        }
        match stdout.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => bytes.extend_from_slice(&buffer[..read]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(AudioError::Unreadable(error.to_string())),
        }
    }
    let status = child.wait().map_err(|error| AudioError::Unreadable(error.to_string()))?;
    let samples: Vec<f32> = bytes.chunks_exact(4).map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])).collect();
    if !status.success() || samples.is_empty() {
        return Err(AudioError::Unreadable("ffmpeg couldn't read it".into()));
    }
    Ok(samples)
}

/// `input` at `from` Hz as `to` Hz: averaged over each output sample's
/// span when going down (so nothing above the new Nyquist folds back as
/// much), linear in between when going up.
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || input.is_empty() {
        return input.to_vec();
    }
    let ratio = f64::from(from) / f64::from(to);
    let count = ((input.len() as f64) / ratio).round().max(1.0) as usize;
    let mut output = Vec::with_capacity(count);
    for index in 0..count {
        let center = index as f64 * ratio;
        if ratio > 1.0 {
            let start = (center - ratio / 2.0).max(0.0) as usize;
            let end = ((center + ratio / 2.0).ceil() as usize).clamp(start + 1, input.len());
            let span = &input[start.min(input.len() - 1)..end];
            output.push(span.iter().sum::<f32>() / span.len() as f32);
        } else {
            let left = (center.floor() as usize).min(input.len() - 1);
            let right = (left + 1).min(input.len() - 1);
            let fraction = (center - left as f64) as f32;
            output.push(input[left] * (1.0 - fraction) + input[right] * fraction);
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 16-bit mono WAV of a 440 Hz tone.
    fn wav(rate: u32, seconds: f64) -> Vec<u8> {
        let frames = (f64::from(rate) * seconds) as u32;
        let mut data = Vec::new();
        for frame in 0..frames {
            let value = (f64::from(frame) / f64::from(rate) * 440.0 * std::f64::consts::TAU).sin() * 0.5;
            data.extend(((value * f64::from(i16::MAX)) as i16).to_le_bytes());
        }
        let mut file = b"RIFF".to_vec();
        file.extend((36 + data.len() as u32).to_le_bytes());
        file.extend(b"WAVEfmt ");
        file.extend(16u32.to_le_bytes());
        file.extend(1u16.to_le_bytes());
        file.extend(1u16.to_le_bytes());
        file.extend(rate.to_le_bytes());
        file.extend((rate * 2).to_le_bytes());
        file.extend(2u16.to_le_bytes());
        file.extend(16u16.to_le_bytes());
        file.extend(b"data");
        file.extend((data.len() as u32).to_le_bytes());
        file.extend(data);
        file
    }

    #[test]
    fn decodes_a_wav_to_16_khz() {
        let path = std::env::temp_dir().join(format!("aktar-audio-{}.wav", crate::util::new_id()));
        std::fs::write(&path, wav(44_100, 1.5)).unwrap();
        let samples = decode_with_symphonia(&path, &AtomicBool::new(false)).unwrap();
        let _ = std::fs::remove_file(&path);
        assert!((samples.len() as i64 - 24_000).abs() <= 2, "{}", samples.len());
        let peak = samples.iter().fold(0f32, |peak, sample| peak.max(sample.abs()));
        assert!(peak > 0.4 && peak < 0.55, "{peak}");
    }

    #[test]
    fn cancels_and_refuses_what_it_cant_read() {
        let path = std::env::temp_dir().join(format!("aktar-audio-{}.mp4", crate::util::new_id()));
        std::fs::write(&path, b"not a video").unwrap();
        assert!(matches!(decode_with_symphonia(&path, &AtomicBool::new(false)), Err(AudioError::Unreadable(_))));
        std::fs::write(&path, wav(16_000, 0.2)).unwrap();
        assert_eq!(decode_with_symphonia(&path, &AtomicBool::new(true)), Err(AudioError::Cancelled));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn resamples() {
        assert_eq!(resample(&[1.0, 2.0], 16_000, 16_000), vec![1.0, 2.0]);
        let down = resample(&[1.0; 48], 48_000, 16_000);
        assert_eq!(down.len(), 16);
        assert!(down.iter().all(|sample| (*sample - 1.0).abs() < 1e-6));
        let up = resample(&[0.0, 1.0], 8_000, 16_000);
        assert_eq!(up, vec![0.0, 0.5, 1.0, 1.0]);
    }
}
