//! Sampling at the GIF's frame rate and GIF delays (hundredths of a
//! second).

/// Browsers show delays under 2 (20 ms) as 10, so no frame is shorter.
pub(crate) const MIN_DELAY_CS: u16 = 2;

/// The GIF's size for a source of `width` x `height` and a maximum width
/// (0: the source's), keeping the aspect ratio and never upscaling.
pub fn output_size(width: u32, height: u32, max_width: u32) -> (u32, u32) {
    if max_width == 0 || width <= max_width {
        return (width, height);
    }
    let scaled = (u64::from(height) * u64::from(max_width) + u64::from(width) / 2) / u64::from(width);
    (max_width, (scaled as u32).max(1))
}

/// Milliseconds to the nearest hundredth of a second. Every frame's start
/// is rounded on the timeline, so the delays (differences of rounded
/// starts) add up to the rounded length, never drifting.
pub(crate) fn centiseconds(ms: u64) -> u64 {
    (ms + 5) / 10
}

/// The delays of a frame shown from `start_cs` to `end_cs`: one, or more
/// when it's longer than a GIF delay can hold.
pub(crate) fn delays(start_cs: u64, end_cs: u64) -> Vec<u16> {
    let mut left = end_cs.saturating_sub(start_cs).max(u64::from(MIN_DELAY_CS));
    let mut out = Vec::new();
    const CHUNK: u64 = 60_000;
    while left > u64::from(u16::MAX) {
        out.push(CHUNK as u16);
        left -= CHUNK;
    }
    out.push(left as u16);
    out
}

/// Picks frames at the frame rate from whatever the decoder gives.
#[derive(Debug, Clone)]
pub(crate) struct Sampler {
    interval_ms: f64,
    next_due_ms: f64,
}

impl Sampler {
    pub(crate) fn new(fps: u32) -> Self {
        Sampler { interval_ms: 1000.0 / f64::from(fps.max(1)), next_due_ms: 0.0 }
    }

    /// Whether a frame at `relative_ms` is the next sample: it's at most
    /// 3 ms early (decoders round timestamps to whole milliseconds), and at
    /// least the shortest delay after the frame before (`last_start_cs`).
    pub(crate) fn wants(&self, relative_ms: u64, last_start_cs: Option<u64>) -> bool {
        if let Some(last) = last_start_cs {
            if centiseconds(relative_ms) < last + u64::from(MIN_DELAY_CS) {
                return false;
            }
        }
        relative_ms as f64 >= self.next_due_ms - 3.0
    }

    /// The frame at `relative_ms` was taken: the next one is due one
    /// interval after the sample slot it filled. That slot is the last one
    /// started by then (floor, with the 3 ms `wants` allows early): rounding
    /// to the nearest slot skipped slots, so 30 fps made into 25 fps came
    /// out at 20 fps.
    pub(crate) fn took(&mut self, relative_ms: u64) {
        let slot = ((relative_ms as f64 + 3.0) / self.interval_ms).floor();
        self.next_due_ms = (slot + 1.0) * self.interval_ms;
    }
}
