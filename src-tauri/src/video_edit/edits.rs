//! The trim editor's edit list (the Mac repo's docs/recording-tools.md,
//! part 3), saved next to the capture as `edits.json` so Edit Again opens
//! it as it was:
//!
//! ```json
//! { "version": 1, "duration": 12.4, "ranges": [[0.5, 4.0], [6.2, 12.4]],
//!   "muted": [[1.0, 2.0]], "speed": 1.5 }
//! ```
//!
//! `ranges` are the kept parts of the source in seconds, in order; what's
//! between them was cut. `muted` are source times without sound (the
//! whole video muted is one range over all of it). `speed` is 0.5, 1, 1.5
//! or 2 for the whole video. Everything here is pure and tested; the same
//! rules are in the editor's TypeScript (src/lib/videoEdits.ts).

use serde::{Deserialize, Serialize};

pub const SPEEDS: [f64; 4] = [0.5, 1.0, 1.5, 2.0];
/// Kept parts shorter than this are dropped (a stray click on the
/// timeline), and edges closer than this meet.
pub const MIN_RANGE: f64 = 0.05;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Edits {
    pub version: u32,
    /// The source's length in seconds.
    pub duration: f64,
    pub ranges: Vec<[f64; 2]>,
    pub muted: Vec<[f64; 2]>,
    pub speed: f64,
}

impl Default for Edits {
    fn default() -> Self {
        Self { version: 1, duration: 0.0, ranges: Vec::new(), muted: Vec::new(), speed: 1.0 }
    }
}

/// Sorted, merged, clipped to `0..duration`, without tiny pieces.
fn tidy(ranges: &[[f64; 2]], duration: f64) -> Vec<[f64; 2]> {
    let mut list: Vec<[f64; 2]> = ranges
        .iter()
        .filter(|range| range[0].is_finite() && range[1].is_finite())
        .map(|range| [range[0].clamp(0.0, duration), range[1].clamp(0.0, duration)])
        .filter(|range| range[1] - range[0] >= MIN_RANGE)
        .collect();
    list.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let mut merged: Vec<[f64; 2]> = Vec::new();
    for range in list {
        match merged.last_mut() {
            Some(last) if range[0] <= last[1] + MIN_RANGE => last[1] = last[1].max(range[1]),
            _ => merged.push(range),
        }
    }
    merged
}

#[cfg(test)] // the editor's math lives in videoEdits.ts; kept here to test the same rules
/// The kept parts of a video of `duration` seconds trimmed to
/// `start..end` with `cuts` taken out.
pub fn kept_ranges(duration: f64, start: f64, end: f64, cuts: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut kept = tidy(&[[start, end]], duration);
    for cut in tidy(cuts, duration) {
        kept = kept
            .into_iter()
            .flat_map(|range| {
                if cut[1] <= range[0] || cut[0] >= range[1] {
                    vec![range]
                } else {
                    [[range[0], cut[0]], [cut[1], range[1]]].into_iter().filter(|piece| piece[1] - piece[0] >= MIN_RANGE).collect()
                }
            })
            .collect();
    }
    kept
}

impl Edits {
    #[cfg(test)] // the editor's math lives in videoEdits.ts; kept here to test the same rules
    /// No edits: the whole video at normal speed.
    pub fn original(duration: f64) -> Self {
        Self { duration, ranges: vec![[0.0, duration]], ..Self::default() }
    }

    /// Read leniently: ranges tidied, an odd speed back to 1, and nothing
    /// kept at all read as the whole video.
    pub fn normalized(mut self) -> Self {
        let duration = if self.duration.is_finite() && self.duration > 0.0 { self.duration } else { 0.0 };
        self.version = 1;
        self.duration = duration;
        self.ranges = tidy(&self.ranges, duration);
        if self.ranges.is_empty() {
            self.ranges = vec![[0.0, duration]];
        }
        self.muted = tidy(&self.muted, duration);
        if !SPEEDS.iter().any(|speed| (speed - self.speed).abs() < 1e-9) {
            self.speed = 1.0;
        }
        self
    }

    pub fn is_unchanged(&self) -> bool {
        let whole = self.ranges.len() == 1 && self.ranges[0][0] <= MIN_RANGE && self.ranges[0][1] >= self.duration - MIN_RANGE;
        whole && (self.speed - 1.0).abs() < 1e-9 && self.muted_kept().is_empty()
    }

    /// The muted parts that are kept (muting a cut part changes nothing).
    pub fn muted_kept(&self) -> Vec<[f64; 2]> {
        let mut list = Vec::new();
        for muted in &self.muted {
            for range in &self.ranges {
                let (start, end) = (muted[0].max(range[0]), muted[1].min(range[1]));
                if end - start >= MIN_RANGE / 2.0 {
                    list.push([start, end]);
                }
            }
        }
        list
    }

    /// The result's length in seconds.
    pub fn output_duration(&self) -> f64 {
        self.ranges.iter().map(|range| range[1] - range[0]).sum::<f64>() / self.speed
    }

    #[cfg(test)] // the editor's math lives in videoEdits.ts; kept here to test the same rules
    /// Where source time `t` lands in the result, or none when it's cut.
    pub fn to_output(&self, t: f64) -> Option<f64> {
        let mut before = 0.0;
        for range in &self.ranges {
            if t >= range[0] && t <= range[1] {
                return Some((before + t - range[0]) / self.speed);
            }
            before += range[1] - range[0];
        }
        None
    }

    #[cfg(test)] // the editor's math lives in videoEdits.ts; kept here to test the same rules
    /// The source time shown at `t` seconds of the result.
    pub fn to_source(&self, t: f64) -> f64 {
        let mut left = (t * self.speed).max(0.0);
        for range in &self.ranges {
            let length = range[1] - range[0];
            if left <= length {
                return range[0] + left;
            }
            left -= length;
        }
        self.ranges.last().map_or(0.0, |range| range[1])
    }

    /// Where each kept range starts in the result (seconds).
    pub fn output_offsets(&self) -> Vec<f64> {
        let mut offsets = Vec::with_capacity(self.ranges.len());
        let mut before = 0.0;
        for range in &self.ranges {
            offsets.push(before / self.speed);
            before += range[1] - range[0];
        }
        offsets
    }

    pub fn is_muted_at(&self, t: f64) -> bool {
        self.muted.iter().any(|range| t >= range[0] && t < range[1])
    }

    /// Whether the result can be cut out of the source without encoding:
    /// one kept part, normal speed, nothing muted, and its start at the
    /// source's beginning or on a key frame. `key_frame_before_start` is
    /// the key frame the source starts decoding from at that point, and
    /// `frame` one frame's length.
    pub fn is_passthrough(&self, key_frame_before_start: Option<f64>, frame: f64) -> bool {
        if self.ranges.len() != 1 || (self.speed - 1.0).abs() > 1e-9 || !self.muted_kept().is_empty() {
            return false;
        }
        let start = self.ranges[0][0];
        start <= frame / 2.0 || key_frame_before_start.is_some_and(|key| (start - key).abs() <= frame / 2.0)
    }

    /// Only the start of the result moved: what's left to check for a
    /// passthrough is whether that start is a key frame.
    #[cfg_attr(target_os = "linux", allow(dead_code))] // Linux tries a passthrough and falls back
    pub fn needs_key_frame_check(&self) -> bool {
        self.ranges.len() == 1 && (self.speed - 1.0).abs() < 1e-9 && self.muted_kept().is_empty() && self.ranges[0][0] > 0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_ranges_from_trims_and_cuts() {
        assert_eq!(kept_ranges(10.0, 0.0, 10.0, &[]), vec![[0.0, 10.0]]);
        assert_eq!(kept_ranges(10.0, 1.0, 9.0, &[[3.0, 4.0]]), vec![[1.0, 3.0], [4.0, 9.0]]);
        // Overlapping cuts merge; a cut past the trim changes nothing.
        assert_eq!(kept_ranges(10.0, 0.0, 10.0, &[[2.0, 4.0], [3.0, 5.0], [9.5, 12.0]]), vec![[0.0, 2.0], [5.0, 9.5]]);
        // A cut at the very start is a trim.
        assert_eq!(kept_ranges(10.0, 0.0, 10.0, &[[0.0, 2.0]]), vec![[2.0, 10.0]]);
        // Slivers left by a cut go.
        assert_eq!(kept_ranges(10.0, 0.0, 10.0, &[[0.01, 5.0]]), vec![[5.0, 10.0]]);
        // Everything cut.
        assert!(kept_ranges(10.0, 2.0, 4.0, &[[1.0, 5.0]]).is_empty());
    }

    #[test]
    fn maps_time_with_cuts_and_speed() {
        let edits = Edits { duration: 10.0, ranges: vec![[1.0, 3.0], [5.0, 9.0]], speed: 2.0, ..Edits::default() };
        assert_eq!(edits.output_duration(), 3.0);
        assert_eq!(edits.to_output(1.0), Some(0.0));
        assert_eq!(edits.to_output(3.0), Some(1.0));
        assert_eq!(edits.to_output(4.0), None);
        assert_eq!(edits.to_output(5.0), Some(1.0));
        assert_eq!(edits.to_output(9.0), Some(3.0));
        assert_eq!(edits.to_source(0.5), 2.0);
        assert_eq!(edits.to_source(1.5), 6.0);
        assert_eq!(edits.to_source(99.0), 9.0);
        assert_eq!(edits.output_offsets(), vec![0.0, 1.0]);
        let slow = Edits { speed: 0.5, ..edits };
        assert_eq!(slow.output_duration(), 12.0);
        assert_eq!(slow.to_output(2.0), Some(2.0));
    }

    #[test]
    fn detects_passthrough() {
        let frame = 1.0 / 60.0;
        let end_only = Edits { duration: 10.0, ranges: vec![[0.0, 6.0]], ..Edits::default() };
        assert!(end_only.is_passthrough(None, frame));
        assert!(!end_only.needs_key_frame_check());
        let start = Edits { ranges: vec![[2.0, 6.0]], ..end_only.clone() };
        assert!(start.needs_key_frame_check());
        assert!(start.is_passthrough(Some(2.0), frame));
        assert!(!start.is_passthrough(Some(0.0), frame));
        assert!(!start.is_passthrough(None, frame));
        let cut = Edits { ranges: vec![[0.0, 2.0], [3.0, 6.0]], ..end_only.clone() };
        assert!(!cut.is_passthrough(None, frame));
        let fast = Edits { speed: 1.5, ..end_only.clone() };
        assert!(!fast.is_passthrough(None, frame));
        let muted = Edits { muted: vec![[1.0, 2.0]], ..end_only.clone() };
        assert!(!muted.is_passthrough(None, frame));
        // Muting only a part that's cut away changes nothing.
        let muted_cut = Edits { muted: vec![[7.0, 9.0]], ..end_only };
        assert!(muted_cut.is_passthrough(None, frame));
    }

    #[test]
    fn reads_leniently() {
        let edits: Edits = serde_json::from_str(r#"{"duration": 8, "ranges": [[5, 9], [0, 2], [1, 3]], "muted": [[2, 1]], "speed": 3, "extra": true}"#).unwrap();
        let edits = edits.normalized();
        assert_eq!(edits.ranges, vec![[0.0, 3.0], [5.0, 8.0]]);
        assert!(edits.muted.is_empty());
        assert_eq!(edits.speed, 1.0);
        let empty: Edits = serde_json::from_str(r#"{"duration": 4}"#).unwrap();
        assert_eq!(empty.normalized(), Edits::original(4.0));
        assert!(Edits::original(4.0).is_unchanged());
        assert!(!Edits { speed: 2.0, ..Edits::original(4.0) }.is_unchanged());
        let json = serde_json::to_string(&Edits::original(2.5)).unwrap();
        assert_eq!(json, r#"{"version":1,"duration":2.5,"ranges":[[0.0,2.5]],"muted":[],"speed":1.0}"#);
    }

    #[test]
    fn mutes_by_source_time() {
        let edits = Edits { duration: 10.0, ranges: vec![[0.0, 4.0], [6.0, 10.0]], muted: vec![[3.0, 7.0]], ..Edits::default() };
        assert!(edits.is_muted_at(3.5) && edits.is_muted_at(6.5) && !edits.is_muted_at(7.0));
        assert_eq!(edits.muted_kept(), vec![[3.0, 4.0], [6.0, 7.0]]);
    }
}
