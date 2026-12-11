//! The length of a fragmented MP4 from its fragments. GStreamer's qtdemux
//! reports only the first fragment's length for the recordings Linux makes
//! (`mp4mux fragment-duration=... streamable=true` writes no total), so the
//! trim editor showed 2 s of an 11 s video. This reads box headers only and
//! skips the media data.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Seconds from the start to the end of the last sample of the longest
/// track, or none when the file isn't a fragmented MP4.
pub fn duration(path: &Path) -> Option<f64> {
    let mut file = std::fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    let mut tracks = Tracks::default();
    let mut ends: HashMap<u32, u64> = HashMap::new();
    let mut at = 0u64;
    while at + 8 <= length {
        let (kind, size, header) = box_header(&mut file, at, length)?;
        match &kind {
            b"moov" => tracks = moov(&read_body(&mut file, at + header, size - header)?),
            b"moof" => {
                for (track, end) in moof(&read_body(&mut file, at + header, size - header)?, &tracks) {
                    let entry = ends.entry(track).or_default();
                    *entry = (*entry).max(end);
                }
            }
            _ => {}
        }
        at += size;
    }
    ends.iter()
        .filter_map(|(track, end)| tracks.timescale.get(track).filter(|scale| **scale > 0).map(|scale| *end as f64 / f64::from(*scale)))
        .fold(None, |longest: Option<f64>, seconds| Some(longest.map_or(seconds, |longest| longest.max(seconds))))
}

#[derive(Default)]
struct Tracks {
    timescale: HashMap<u32, u32>,
    default_duration: HashMap<u32, u32>,
}

/// A box's type, whole size and header size at `at`.
fn box_header(file: &mut std::fs::File, at: u64, length: u64) -> Option<([u8; 4], u64, u64)> {
    file.seek(SeekFrom::Start(at)).ok()?;
    let mut head = [0u8; 8];
    file.read_exact(&mut head).ok()?;
    let kind = [head[4], head[5], head[6], head[7]];
    let (size, header) = match u32::from_be_bytes([head[0], head[1], head[2], head[3]]) {
        0 => (length - at, 8),
        1 => {
            let mut large = [0u8; 8];
            file.read_exact(&mut large).ok()?;
            (u64::from_be_bytes(large), 16)
        }
        size => (u64::from(size), 8),
    };
    (size >= header && at + size <= length).then_some((kind, size, header))
}

fn read_body(file: &mut std::fs::File, at: u64, size: u64) -> Option<Vec<u8>> {
    // moov and moof are small; a huge one isn't a box this reads.
    if size > 64 * 1024 * 1024 {
        return None;
    }
    file.seek(SeekFrom::Start(at)).ok()?;
    let mut body = vec![0u8; size as usize];
    file.read_exact(&mut body).ok()?;
    Some(body)
}

/// The boxes directly inside `data`: (type, body).
fn children(data: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + 8 <= data.len() {
        let size = u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]) as usize;
        let kind = [data[at + 4], data[at + 5], data[at + 6], data[at + 7]];
        let (size, header) = match size {
            0 => (data.len() - at, 8),
            1 if at + 16 <= data.len() => (u64_at(data, at + 8).unwrap_or(0) as usize, 16),
            size => (size, 8),
        };
        if size < header || at + size > data.len() {
            break;
        }
        out.push((kind, &data[at + header..at + size]));
        at += size;
    }
    out
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4).map(|bytes| u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn u64_at(data: &[u8], at: usize) -> Option<u64> {
    data.get(at..at + 8).map(|bytes| u64::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7]]))
}

fn find<'a>(data: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    children(data).into_iter().find(|(found, _)| found == kind).map(|(_, body)| body)
}

/// Each track's timescale (mdhd) and default sample duration (trex).
fn moov(data: &[u8]) -> Tracks {
    let mut tracks = Tracks::default();
    for (kind, body) in children(data) {
        match &kind {
            b"trak" => {
                let id = find(body, b"tkhd").and_then(|tkhd| u32_at(tkhd, if tkhd.first() == Some(&1) { 20 } else { 12 }));
                let scale = find(body, b"mdia").and_then(|mdia| find(mdia, b"mdhd")).and_then(|mdhd| u32_at(mdhd, if mdhd.first() == Some(&1) { 20 } else { 12 }));
                if let (Some(id), Some(scale)) = (id, scale) {
                    tracks.timescale.insert(id, scale);
                }
            }
            b"mvex" => {
                for (kind, trex) in children(body) {
                    if &kind == b"trex" {
                        if let (Some(id), Some(duration)) = (u32_at(trex, 4), u32_at(trex, 12)) {
                            tracks.default_duration.insert(id, duration);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    tracks
}

/// Where each track's samples in this fragment end, in its timescale.
fn moof(data: &[u8], tracks: &Tracks) -> Vec<(u32, u64)> {
    let mut out = Vec::new();
    for (kind, traf) in children(data) {
        if &kind != b"traf" {
            continue;
        }
        let Some(tfhd) = find(traf, b"tfhd") else { continue };
        let Some(track) = u32_at(tfhd, 4) else { continue };
        let flags = u32_at(tfhd, 0).unwrap_or(0) & 0x00ff_ffff;
        // Optional fields after the track id, in this order.
        let mut at = 8;
        if flags & 0x1 != 0 {
            at += 8;
        }
        if flags & 0x2 != 0 {
            at += 4;
        }
        let default_duration = if flags & 0x8 != 0 { u32_at(tfhd, at) } else { tracks.default_duration.get(&track).copied() }.unwrap_or(0);
        let base = find(traf, b"tfdt").and_then(|tfdt| if tfdt.first() == Some(&1) { u64_at(tfdt, 4) } else { u32_at(tfdt, 4).map(u64::from) });
        let mut total = 0u64;
        for (kind, trun) in children(traf) {
            if &kind == b"trun" {
                total += trun_duration(trun, default_duration);
            }
        }
        if let Some(base) = base {
            out.push((track, base + total));
        }
    }
    out
}

fn trun_duration(trun: &[u8], default_duration: u32) -> u64 {
    let flags = u32_at(trun, 0).unwrap_or(0) & 0x00ff_ffff;
    let count = u64::from(u32_at(trun, 4).unwrap_or(0));
    if flags & 0x100 == 0 {
        return count * u64::from(default_duration);
    }
    let mut at = 8;
    if flags & 0x1 != 0 {
        at += 4;
    }
    if flags & 0x4 != 0 {
        at += 4;
    }
    let per_sample = 4 * [0x100, 0x200, 0x400, 0x800].iter().filter(|bit| flags & **bit != 0).count();
    let mut total = 0u64;
    for _ in 0..count {
        let Some(duration) = u32_at(trun, at) else { break };
        total += u64::from(duration);
        at += per_sample;
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }

    fn full(version: u8, flags: u32, rest: &[u8]) -> Vec<u8> {
        let mut out = ((u32::from(version) << 24) | flags).to_be_bytes().to_vec();
        out.extend_from_slice(rest);
        out
    }

    fn trak(id: u32, timescale: u32) -> Vec<u8> {
        let mut tkhd = vec![0u8; 8];
        tkhd.extend_from_slice(&id.to_be_bytes());
        tkhd.extend_from_slice(&[0u8; 72]);
        let mut mdhd = vec![0u8; 8];
        mdhd.extend_from_slice(&timescale.to_be_bytes());
        mdhd.extend_from_slice(&[0u8; 8]);
        let mdia = mp4_box(b"mdia", &mp4_box(b"mdhd", &full(0, 0, &mdhd)));
        mp4_box(b"trak", &[mp4_box(b"tkhd", &full(0, 0, &tkhd)), mdia].concat())
    }

    fn trex(id: u32, default_duration: u32) -> Vec<u8> {
        let mut body = id.to_be_bytes().to_vec();
        body.extend_from_slice(&1u32.to_be_bytes());
        body.extend_from_slice(&default_duration.to_be_bytes());
        body.extend_from_slice(&[0u8; 8]);
        mp4_box(b"trex", &full(0, 0, &body))
    }

    /// A fragment of `track` from `base` with `durations` per sample, or
    /// `count` samples of the default duration.
    fn moof(track: u32, base: u64, durations: &[u32], count: u32) -> Vec<u8> {
        let tfhd = mp4_box(b"tfhd", &full(0, 0x2_0000, &track.to_be_bytes()));
        let tfdt = mp4_box(b"tfdt", &full(1, 0, &base.to_be_bytes()));
        let trun = if durations.is_empty() {
            let mut body = count.to_be_bytes().to_vec();
            body.extend_from_slice(&0u32.to_be_bytes());
            mp4_box(b"trun", &full(0, 0x1, &body))
        } else {
            // Data offset, then duration and size per sample.
            let mut body = (durations.len() as u32).to_be_bytes().to_vec();
            body.extend_from_slice(&0u32.to_be_bytes());
            for duration in durations {
                body.extend_from_slice(&duration.to_be_bytes());
                body.extend_from_slice(&100u32.to_be_bytes());
            }
            mp4_box(b"trun", &full(0, 0x301, &body))
        };
        mp4_box(b"moof", &mp4_box(b"traf", &[tfhd, tfdt, trun].concat()))
    }

    #[test]
    fn the_last_fragment_sets_the_length() {
        let moov = mp4_box(b"moov", &[trak(1, 90_000), trak(2, 48_000), mp4_box(b"mvex", &[trex(1, 1500), trex(2, 1024)].concat())].concat());
        let mut file = mp4_box(b"ftyp", b"isom\0\0\0\0");
        file.extend(moov);
        // Video: 2 s fragments of 60 fps (1500 each at 90 kHz), the last
        // one with its own durations; sound: 1024-sample frames.
        for n in 0..5u64 {
            file.extend(moof(1, n * 180_000, &[], 120));
            file.extend(mp4_box(b"mdat", &[0u8; 64]));
        }
        file.extend(moof(1, 900_000, &[1500, 1500, 3000], 0));
        file.extend(moof(2, 0, &[], 400));
        file.extend(mp4_box(b"mdat", &[0u8; 64]));
        let path = std::env::temp_dir().join(format!("aktar-fragments-{}.mp4", std::process::id()));
        std::fs::write(&path, &file).unwrap();
        let seconds = duration(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        // Video ends at 900000 + 6000 = 10.0667 s, after the sound
        // (409600 / 48000 = 8.53 s).
        assert!((seconds - 906_000.0 / 90_000.0).abs() < 1e-9, "{seconds}");
    }

    #[test]
    fn a_plain_mp4_has_no_fragment_length() {
        let file = [mp4_box(b"ftyp", b"isom\0\0\0\0"), mp4_box(b"moov", &trak(1, 600)), mp4_box(b"mdat", &[0u8; 16])].concat();
        let path = std::env::temp_dir().join(format!("aktar-plain-{}.mp4", std::process::id()));
        std::fs::write(&path, &file).unwrap();
        assert_eq!(duration(&path), None);
        std::fs::remove_file(&path).unwrap();
    }
}
