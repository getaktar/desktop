//! Scrolling capture's stitching (the Mac repo's docs/capture-editor.md,
//! "Scrolling capture"), pure so `docs/scrolling-capture-vectors.json` (a
//! copy of the Mac repo's file) pins it down.
//!
//! Frames are seen as lines along the scroll: rows for a vertical scroll,
//! columns for a horizontal one. Each line is compared as a downscaled
//! grayscale signature (at most `SAMPLES` values across). For a new frame:
//!
//! - identical to the last used frame (or found to have moved by 0): it's
//!   skipped;
//! - the sticky bands are the lines at the start and the end that are the
//!   same as in the first frame (a sticky header or footer), settled with
//!   the first frame that moved; they're left out of the comparison and
//!   kept once (the header from the first frame, the footer from the last);
//! - the offset is the smallest one, from 0 up to the content's length
//!   less `min_overlap`, whose overlapping lines match within `TOLERANCE`;
//!   without one, the capture stops with what was stitched so far.
//!
//! The stitched length is the frame's length plus every offset found, up
//! to `max_length` (30,000 pixels), where it stops too.

use serde::{Deserialize, Serialize};

/// Signature values per line, at most.
const SAMPLES: usize = 128;
/// Mean gray difference (0 to 255) two lines may have and still match.
const TOLERANCE: f32 = 2.0;
/// A sample differing by more than this (0 to 255) counts as different
/// when an offset is checked on every line...
const SAMPLE_THRESHOLD: f32 = 24.0;
/// ...and an offset is no match when more than this share of the overlap's
/// samples (at least 2) are different: rows of a list that repeat their
/// colours and differ only in a number gave a small mean at the wrong
/// offset (found in device QA on the Mac).
const MAX_DIFFERING_SHARE: f32 = 0.005;
/// Below this two lines are the same (sticky bands).
const SAME: f32 = 0.5;
/// Overlap lines sampled for a first look at every offset.
const COARSE_LINES: usize = 32;
/// Offsets with the best first look that are compared on every line.
const CANDIDATES: usize = 4;
/// The longest stitched image, in pixels along the scroll.
pub const MAX_LENGTH: usize = 30_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Direction {
    #[default]
    Vertical,
    Horizontal,
}

/// What a new frame did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Push {
    /// Stitched on, this many pixels further.
    Used(usize),
    /// No movement (or a size that isn't the first frame's).
    Skipped,
    /// No overlap with the last frame: the capture ends.
    NoOverlap,
    /// The maximum length is reached: the capture ends.
    Limit,
}

pub struct Stitcher {
    direction: Direction,
    /// Pixels across a line, and lines per frame.
    across: usize,
    along: usize,
    max_length: usize,
    /// Line-major RGBA: the first frame, the lines added since, the last
    /// used frame.
    first: Vec<u8>,
    appended: Vec<u8>,
    last: Vec<u8>,
    first_signature: Vec<Vec<f32>>,
    last_signature: Vec<Vec<f32>>,
    /// The sticky lines at the start and the end, once settled.
    bands: Option<(usize, usize)>,
    deltas: Vec<usize>,
    stopped: bool,
    stopped_early: bool,
    limited: bool,
}

fn gray(pixel: &[u8]) -> f32 {
    0.299 * f32::from(pixel[0]) + 0.587 * f32::from(pixel[1]) + 0.114 * f32::from(pixel[2])
}

/// A line's signature: block averages of gray across it.
fn signature(line: &[u8]) -> Vec<f32> {
    let pixels = line.len() / 4;
    let count = pixels.clamp(1, SAMPLES);
    (0..count)
        .map(|block| {
            let from = block * pixels / count;
            let to = ((block + 1) * pixels / count).max(from + 1).min(pixels);
            let sum: f32 = (from..to).map(|index| gray(&line[index * 4..index * 4 + 4])).sum();
            sum / (to - from).max(1) as f32
        })
        .collect()
}

fn difference(a: &[f32], b: &[f32]) -> f32 {
    if a.is_empty() {
        return 0.0;
    }
    a.iter().zip(b).map(|(a, b)| (a - b).abs()).sum::<f32>() / a.len() as f32
}

impl Stitcher {
    /// Starts with the first frame (`width` x `height` RGBA rows).
    pub fn new(direction: Direction, width: usize, height: usize, rgba: &[u8], max_length: usize) -> Self {
        let (across, along) = match direction {
            Direction::Vertical => (width, height),
            Direction::Horizontal => (height, width),
        };
        let first = lines(direction, width, height, rgba);
        let first_signature = signatures(&first, across);
        Self {
            direction,
            across,
            along,
            max_length,
            last: first.clone(),
            first,
            appended: Vec::new(),
            last_signature: first_signature.clone(),
            first_signature,
            bands: None,
            deltas: Vec::new(),
            stopped: false,
            stopped_early: false,
            limited: false,
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn deltas(&self) -> &[usize] {
        &self.deltas
    }

    pub fn frames_used(&self) -> usize {
        self.deltas.len() + 1
    }

    /// A frame had no overlap.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn stopped_early(&self) -> bool {
        self.stopped_early
    }

    /// The maximum length was reached.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn limited(&self) -> bool {
        self.limited
    }

    /// The stitched length along the scroll.
    pub fn length(&self) -> usize {
        self.along + self.appended.len() / (self.across * 4).max(1)
    }

    /// Pixels across: the image's width for a vertical scroll.
    pub fn across(&self) -> usize {
        self.across
    }

    pub fn push(&mut self, width: usize, height: usize, rgba: &[u8]) -> Push {
        if self.stopped {
            return if self.limited { Push::Limit } else { Push::NoOverlap };
        }
        let (across, along) = match self.direction {
            Direction::Vertical => (width, height),
            Direction::Horizontal => (height, width),
        };
        if across != self.across || along != self.along || rgba.len() < width * height * 4 {
            return Push::Skipped;
        }
        let frame = lines(self.direction, width, height, rgba);
        if frame == self.last {
            return Push::Skipped;
        }
        let signature = signatures(&frame, self.across);
        let bands = self.bands.unwrap_or_else(|| self.sticky_bands(&signature));
        let Some(delta) = self.offset(&signature, bands) else {
            self.stopped = true;
            self.stopped_early = true;
            return Push::NoOverlap;
        };
        if delta == 0 {
            return Push::Skipped;
        }
        self.bands = Some(bands);
        let line = self.across * 4;
        let (_, bottom) = bands;
        let content_end = self.along - bottom;
        let room = self.max_length.saturating_sub(self.length());
        let added = delta.min(room);
        let from = content_end - delta;
        self.appended.extend_from_slice(&frame[from * line..(from + added) * line]);
        self.deltas.push(added);
        self.last = frame;
        self.last_signature = signature;
        if added < delta || self.length() >= self.max_length {
            self.stopped = true;
            self.limited = true;
            return Push::Limit;
        }
        Push::Used(delta)
    }

    /// The lines at the start and the end the same as in the first frame,
    /// at most a third each and half together, so there's content left to
    /// compare.
    fn sticky_bands(&self, signature: &[Vec<f32>]) -> (usize, usize) {
        let same = |index: usize| difference(&self.first_signature[index], &signature[index]) <= SAME;
        let limit = self.along / 3;
        let top = (0..self.along).take_while(|&index| same(index)).count().min(limit);
        let bottom = (0..self.along).rev().take_while(|&index| same(index)).count().min(limit).min((self.along / 2).saturating_sub(top));
        (top, bottom)
    }

    /// How far the content moved since the last used frame, if it can be
    /// told.
    fn offset(&self, signature: &[Vec<f32>], (top, bottom): (usize, usize)) -> Option<usize> {
        let content = self.along.checked_sub(top + bottom)?;
        let min_overlap = (content / 8).max(8).min(content);
        let previous = &self.last_signature[top..top + content];
        let current = &signature[top..top + content];
        let error = |delta: usize, step: usize| {
            let overlap = content - delta;
            let lines: Vec<usize> = if step <= 1 { (0..overlap).collect() } else { (0..COARSE_LINES).map(|index| index * (overlap - 1) / (COARSE_LINES - 1)).collect() };
            lines.iter().map(|&line| difference(&current[line], &previous[line + delta])).sum::<f32>() / lines.len().max(1) as f32
        };
        let mut coarse: Vec<(usize, f32)> = (0..=content - min_overlap)
            .map(|delta| {
                let overlap = content - delta;
                (delta, error(delta, if overlap > COARSE_LINES { 2 } else { 1 }))
            })
            .collect();
        coarse.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
        coarse
            .into_iter()
            .take(CANDIDATES)
            .map(|(delta, _)| (delta, error(delta, 1)))
            .filter(|(_, full)| *full <= TOLERANCE)
            .filter(|&(delta, _)| {
                let overlap = content - delta;
                let samples: usize = current.first().map_or(0, Vec::len);
                let differing: usize = (0..overlap)
                    .map(|line| current[line].iter().zip(&previous[line + delta]).filter(|(a, b)| (*a - *b).abs() > SAMPLE_THRESHOLD).count())
                    .sum();
                let allowed = (((overlap * samples) as f32 * MAX_DIFFERING_SHARE) as usize).max(2);
                differing <= allowed
            })
            .min_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)))
            .map(|(delta, _)| delta)
    }

    /// One line of the stitched image: the first frame up to its footer,
    /// the lines added, the last frame's footer.
    fn line(&self, index: usize) -> &[u8] {
        let size = self.across * 4;
        let bottom = self.bands.map_or(0, |(_, bottom)| bottom);
        let head = self.along - bottom;
        let added = self.appended.len() / size.max(1);
        if index < head {
            &self.first[index * size..(index + 1) * size]
        } else if index < head + added {
            let at = index - head;
            &self.appended[at * size..(at + 1) * size]
        } else {
            let at = (index - added).min(self.along - 1);
            &self.last[at * size..(at + 1) * size]
        }
    }

    /// The stitched image, every `step`th pixel both ways (1 for the
    /// whole of it): (width, height, RGBA rows).
    pub fn image(&self, step: usize) -> (usize, usize, Vec<u8>) {
        let step = step.max(1);
        let length = self.length();
        let lines: Vec<usize> = (0..length).step_by(step).collect();
        let across: Vec<usize> = (0..self.across).step_by(step).collect();
        let mut rgba = vec![0u8; lines.len() * across.len() * 4];
        match self.direction {
            Direction::Vertical => {
                for (row, &line) in lines.iter().enumerate() {
                    let source = self.line(line);
                    for (column, &pixel) in across.iter().enumerate() {
                        let at = (row * across.len() + column) * 4;
                        rgba[at..at + 4].copy_from_slice(&source[pixel * 4..pixel * 4 + 4]);
                    }
                }
                (across.len(), lines.len(), rgba)
            }
            Direction::Horizontal => {
                let width = lines.len();
                for (column, &line) in lines.iter().enumerate() {
                    let source = self.line(line);
                    for (row, &pixel) in across.iter().enumerate() {
                        let at = (row * width + column) * 4;
                        rgba[at..at + 4].copy_from_slice(&source[pixel * 4..pixel * 4 + 4]);
                    }
                }
                (width, across.len(), rgba)
            }
        }
    }
}

/// A frame as line-major RGBA: its rows, or its columns.
fn lines(direction: Direction, width: usize, height: usize, rgba: &[u8]) -> Vec<u8> {
    match direction {
        Direction::Vertical => rgba[..width * height * 4].to_vec(),
        Direction::Horizontal => {
            let mut columns = vec![0u8; width * height * 4];
            for x in 0..width {
                for y in 0..height {
                    let from = (y * width + x) * 4;
                    let to = (x * height + y) * 4;
                    columns[to..to + 4].copy_from_slice(&rgba[from..from + 4]);
                }
            }
            columns
        }
    }
}

fn signatures(lines: &[u8], across: usize) -> Vec<Vec<f32>> {
    lines.chunks_exact((across * 4).max(4)).map(signature).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const VECTORS_JSON: &str = include_str!("../../../docs/scrolling-capture-vectors.json");

    /// The vectors' page pixel.
    fn page(x: u64, y: u64) -> u8 {
        let value = x.wrapping_mul(73_856_093) ^ y.wrapping_mul(19_349_663) ^ x.wrapping_mul(y).wrapping_mul(83_492_791);
        (value % 256) as u8
    }

    fn frame(direction: Direction, width: usize, height: usize, sticky: usize, offset: u64) -> Vec<u8> {
        let mut rgba = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            for x in 0..width {
                let value = match direction {
                    Direction::Vertical if y < sticky => page(x as u64, 1_000_000 + y as u64),
                    Direction::Vertical => page(x as u64, offset + (y - sticky) as u64),
                    Direction::Horizontal => page(offset + x as u64, y as u64),
                };
                rgba.extend([value, value, value, 255]);
            }
        }
        rgba
    }

    #[test]
    fn the_copy_matches_the_mac_repo() {
        let mac = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mac/docs/scrolling-capture-vectors.json");
        if let Ok(mac) = std::fs::read_to_string(mac) {
            assert_eq!(mac, VECTORS_JSON, "copy mac/docs/scrolling-capture-vectors.json to docs/scrolling-capture-vectors.json");
        }
    }

    #[test]
    fn every_vector_stitches_as_expected() {
        let vectors: Value = serde_json::from_str(VECTORS_JSON).unwrap();
        for case in vectors["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let direction: Direction = serde_json::from_value(case["direction"].clone()).unwrap();
            let (width, height, sticky) = (case["width"].as_u64().unwrap() as usize, case["height"].as_u64().unwrap() as usize, case["sticky"].as_u64().unwrap() as usize);
            let offsets: Vec<u64> = case["offsets"].as_array().unwrap().iter().map(|offset| offset.as_u64().unwrap()).collect();
            let mut stitcher = Stitcher::new(direction, width, height, &frame(direction, width, height, sticky, offsets[0]), MAX_LENGTH);
            for &offset in &offsets[1..] {
                if matches!(stitcher.push(width, height, &frame(direction, width, height, sticky, offset)), Push::NoOverlap | Push::Limit) {
                    break;
                }
            }
            let expect = &case["expect"];
            let deltas: Vec<usize> = expect["deltas"].as_array().unwrap().iter().map(|delta| delta.as_u64().unwrap() as usize).collect();
            assert_eq!(stitcher.deltas(), deltas.as_slice(), "{name}");
            assert_eq!(stitcher.frames_used(), expect["framesUsed"].as_u64().unwrap() as usize, "{name}");
            assert_eq!(stitcher.length(), expect["length"].as_u64().unwrap() as usize, "{name}");
            assert_eq!(stitcher.stopped_early(), expect["stoppedEarly"].as_bool().unwrap(), "{name}");
            // The stitched image is the page: header once, then the content.
            let (image_width, image_height, rgba) = stitcher.image(1);
            let length = stitcher.length();
            assert_eq!((image_width, image_height), if direction == Direction::Vertical { (width, length) } else { (length, height) }, "{name}");
            if !stitcher.stopped_early() {
                for (x, y) in [(0usize, 0usize), (5, length / 2), (width.min(length) - 1, length - 1)] {
                    let (px, py) = if direction == Direction::Vertical { (x, y) } else { (y, x.min(height - 1)) };
                    let expected = match direction {
                        Direction::Vertical if py < sticky => page(px as u64, 1_000_000 + py as u64),
                        Direction::Vertical => page(px as u64, offsets[0] + (py - sticky) as u64),
                        Direction::Horizontal => page(offsets[0] + px as u64, py as u64),
                    };
                    assert_eq!(rgba[(py * image_width + px) * 4], expected, "{name} at {px},{py}");
                }
            }
        }
    }

    #[test]
    fn stops_at_the_maximum_length() {
        let (width, height) = (32, 100);
        let mut stitcher = Stitcher::new(Direction::Vertical, width, height, &frame(Direction::Vertical, width, height, 0, 0), 150);
        assert_eq!(stitcher.push(width, height, &frame(Direction::Vertical, width, height, 0, 30)), Push::Used(30));
        assert_eq!(stitcher.push(width, height, &frame(Direction::Vertical, width, height, 0, 60)), Push::Limit);
        assert_eq!(stitcher.length(), 150);
        assert!(stitcher.limited() && !stitcher.stopped_early());
        assert_eq!(stitcher.push(width, height, &frame(Direction::Vertical, width, height, 0, 90)), Push::Limit);
        let (_, preview_height, _) = stitcher.image(4);
        assert_eq!(preview_height, 38);
    }

    #[test]
    fn a_frame_of_another_size_is_skipped() {
        let mut stitcher = Stitcher::new(Direction::Vertical, 8, 40, &frame(Direction::Vertical, 8, 40, 0, 0), MAX_LENGTH);
        assert_eq!(stitcher.push(8, 41, &frame(Direction::Vertical, 8, 41, 0, 10)), Push::Skipped);
        assert_eq!(stitcher.frames_used(), 1);
    }

    /// A list whose rows repeat their colours every 10 rows and differ only
    /// in a small "number" (found on the Mac in device QA: a jump past the
    /// visible area matched a row 10 further on and rows went missing).
    fn list_frame(offset: usize) -> Vec<u8> {
        let (width, height, row_height) = (512, 360, 36);
        let mut rgba = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            let page_y = offset + y;
            let (row, in_row) = (page_y / row_height, page_y % row_height);
            for x in 0..width {
                let mut value = (150 + (row % 10) * 9) as u8;
                if (8..28).contains(&in_row) && (16..64).contains(&x) && (row >> ((x - 16) / 8)) & 1 == 1 {
                    value = 30;
                }
                rgba.extend([value, value, value, 255]);
            }
        }
        rgba
    }

    #[test]
    fn repeating_rows_need_their_numbers_to_match() {
        let mut stitcher = Stitcher::new(Direction::Vertical, 512, 360, &list_frame(0), MAX_LENGTH);
        assert_eq!(stitcher.push(512, 360, &list_frame(100)), Push::Used(100));
        // 900 px on: no real overlap, only rows that look alike 10 rows on.
        assert_eq!(stitcher.push(512, 360, &list_frame(1000)), Push::NoOverlap);
    }
}
