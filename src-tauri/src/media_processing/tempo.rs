//! Changing the speed of sound without changing its pitch (the trim
//! editor's 0.5x, 1.5x and 2x, the Mac repo's docs/recording-tools.md part
//! 3): WSOLA, waveform-similarity overlap-add. Frames of 1024 samples are
//! taken from the input at the speed's pace, each nudged (by up to 5 ms)
//! to where it best continues the frame before, and laid over each other
//! half by half with a Hann window. Shared by Windows and Linux.

/// Samples per frame (about 21 ms at 48 kHz).
const FRAME: usize = 1024;
/// Output step: frames overlap by half.
const HOP: usize = FRAME / 2;
/// How far a frame may move to fit, in samples (5 ms at 48 kHz).
const SEARCH: usize = 240;
/// The similarity is measured on every 4th sample, which is plenty.
const STEP: usize = 4;

/// Interleaved f32 samples in, the same at another speed out.
pub struct Tempo {
    speed: f64,
    channels: usize,
    /// Input not used up yet; `input[0]` is input frame `base`.
    input: Vec<f32>,
    base: usize,
    /// Where the next frame would start without nudging (input frames).
    next: f64,
    /// Where the last frame was taken from.
    previous: Option<usize>,
    /// The second half of the last frame, waiting for the next one.
    tail: Vec<f32>,
    window: Vec<f32>,
}

impl Tempo {
    pub fn new(speed: f64, channels: usize) -> Self {
        // A periodic Hann window: two halves overlapping add up to one.
        let window = (0..FRAME).map(|i| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / FRAME as f64).cos()) as f32).collect();
        Self { speed, channels: channels.max(1), input: Vec::new(), base: 0, next: 0.0, previous: None, tail: vec![0.0; HOP * channels.max(1)], window }
    }

    fn passthrough(&self) -> bool {
        (self.speed - 1.0).abs() < 1e-6
    }

    fn frames(&self) -> usize {
        self.input.len() / self.channels
    }

    /// Adds samples, returns what's ready.
    pub fn push(&mut self, samples: &[f32]) -> Vec<f32> {
        if self.passthrough() {
            return samples.to_vec();
        }
        self.input.extend_from_slice(samples);
        let mut out = Vec::new();
        loop {
            let position = self.next.round() as usize;
            let low = position.saturating_sub(SEARCH).max(self.base);
            let high = position + SEARCH;
            let template = self.previous.map(|previous| previous + HOP);
            let needed = (high + FRAME).max(template.map_or(0, |start| start + FRAME));
            if needed > self.base + self.frames() {
                break;
            }
            let best = match template {
                Some(start) => self.best_fit(low, high, start),
                None => position.max(self.base),
            };
            self.add_frame(best, &mut out);
            self.previous = Some(best);
            self.next += HOP as f64 * self.speed;
            self.trim();
        }
        out
    }

    /// The rest, once the input has ended.
    pub fn finish(&mut self) -> Vec<f32> {
        if self.passthrough() {
            return Vec::new();
        }
        let mut out = self.push(&vec![0.0; (FRAME + 2 * SEARCH) * self.channels]);
        out.extend_from_slice(&self.tail);
        out
    }

    fn mono(&self, frame: usize) -> f32 {
        let at = (frame - self.base) * self.channels;
        self.input[at..at + self.channels].iter().sum()
    }

    /// The start in `low..=high` whose frame looks most like the one at
    /// `template` (normalized cross-correlation).
    fn best_fit(&self, low: usize, high: usize, template: usize) -> usize {
        let mut best = (f32::MIN, low);
        let reference: Vec<f32> = (0..FRAME / 2).step_by(STEP).map(|i| self.mono(template + i)).collect();
        for candidate in low..=high {
            let (mut dot, mut energy) = (0.0f32, 0.0f32);
            for (index, i) in (0..FRAME / 2).step_by(STEP).enumerate() {
                let value = self.mono(candidate + i);
                dot += value * reference[index];
                energy += value * value;
            }
            let score = if energy > 0.0 { dot / energy.sqrt() } else { 0.0 };
            if score > best.0 {
                best = (score, candidate);
            }
        }
        best.1
    }

    fn add_frame(&mut self, start: usize, out: &mut Vec<f32>) {
        let channels = self.channels;
        let at = (start - self.base) * channels;
        for i in 0..HOP {
            for c in 0..channels {
                let value = self.input[at + i * channels + c] * self.window[i];
                out.push(self.tail[i * channels + c] + value);
            }
        }
        for i in 0..HOP {
            for c in 0..channels {
                self.tail[i * channels + c] = self.input[at + (HOP + i) * channels + c] * self.window[HOP + i];
            }
        }
    }

    /// Drops input no frame can use any more.
    fn trim(&mut self) {
        let keep_from = (self.next.round() as usize).saturating_sub(SEARCH).min(self.previous.map_or(usize::MAX, |previous| previous + HOP));
        if keep_from > self.base + 4 * FRAME {
            let drop = (keep_from - self.base).min(self.frames());
            self.input.drain(..drop * self.channels);
            self.base += drop;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(frames: usize, rate: f64, hz: f64) -> Vec<f32> {
        (0..frames).flat_map(|i| {
            let value = (2.0 * std::f64::consts::PI * hz * i as f64 / rate).sin() as f32 * 0.5;
            [value, value]
        }).collect()
    }

    /// Zero crossings per second of the left channel: the pitch.
    fn crossings(samples: &[f32], rate: f64) -> f64 {
        let left: Vec<f32> = samples.iter().step_by(2).copied().collect();
        let count = left.windows(2).filter(|pair| (pair[0] < 0.0) != (pair[1] < 0.0)).count();
        count as f64 / (left.len() as f64 / rate)
    }

    fn run(speed: f64, input: &[f32]) -> Vec<f32> {
        let mut tempo = Tempo::new(speed, 2);
        let mut out = Vec::new();
        for chunk in input.chunks(3000) {
            out.extend(tempo.push(chunk));
        }
        out.extend(tempo.finish());
        out
    }

    #[test]
    fn changes_the_length_but_not_the_pitch() {
        let rate = 48_000.0;
        let input = tone(48_000 * 2, rate, 440.0);
        for speed in [0.5, 1.5, 2.0] {
            let out = run(speed, &input);
            let frames = out.len() / 2;
            let expected = 96_000.0 / speed;
            assert!((frames as f64 - expected).abs() < expected * 0.03, "{speed}x: {frames} frames, {expected} expected");
            // The steady middle, away from the ends.
            let middle = &out[out.len() / 4..out.len() * 3 / 4];
            let pitch = crossings(middle, rate) / 2.0;
            assert!((pitch - 440.0).abs() < 10.0, "{speed}x: {pitch} Hz");
        }
    }

    #[test]
    fn normal_speed_is_untouched() {
        let input = tone(5000, 48_000.0, 300.0);
        assert_eq!(run(1.0, &input), input);
    }
}
