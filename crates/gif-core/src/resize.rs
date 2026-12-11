//! Pixels to RGB at the GIF's size: stride and byte order handled, scaled
//! down by area averaging (each output pixel is the mean of the source
//! area it covers, partly covered pixels weighted by their share).

/// For each output index, the source indices it covers and their weights
/// (summing to 1).
fn contributions(source: usize, target: usize) -> Vec<Vec<(usize, f32)>> {
    let scale = source as f64 / target as f64;
    (0..target)
        .map(|i| {
            let start = i as f64 * scale;
            let end = ((i + 1) as f64 * scale).min(source as f64);
            let mut list = Vec::new();
            let mut s = start.floor() as usize;
            while (s as f64) < end && s < source {
                let lo = start.max(s as f64);
                let hi = end.min((s + 1) as f64);
                if hi > lo {
                    list.push((s, ((hi - lo) / (end - start)) as f32));
                }
                s += 1;
            }
            list
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn to_rgb(
    pixels: &[u8],
    stride: usize,
    src_w: usize,
    src_h: usize,
    out_w: usize,
    out_h: usize,
    bgra: bool,
) -> Vec<[u8; 3]> {
    let (r, b) = if bgra { (2, 0) } else { (0, 2) };
    let at = |x: usize, y: usize| {
        let i = y * stride + x * 4;
        [pixels[i + r], pixels[i + 1], pixels[i + b]]
    };
    if src_w == out_w && src_h == out_h {
        let mut out = Vec::with_capacity(out_w * out_h);
        for y in 0..src_h {
            for x in 0..src_w {
                out.push(at(x, y));
            }
        }
        return out;
    }
    let columns = contributions(src_w, out_w);
    let rows = contributions(src_h, out_h);
    // Across first: every source row at the output width.
    let mut across = vec![[0f32; 3]; out_w * src_h];
    for y in 0..src_h {
        for (x, list) in columns.iter().enumerate() {
            let mut sum = [0f32; 3];
            for &(sx, w) in list {
                let p = at(sx, y);
                for c in 0..3 {
                    sum[c] += f32::from(p[c]) * w;
                }
            }
            across[y * out_w + x] = sum;
        }
    }
    let mut out = Vec::with_capacity(out_w * out_h);
    for list in &rows {
        for x in 0..out_w {
            let mut sum = [0f32; 3];
            for &(sy, w) in list {
                let p = across[sy * out_w + x];
                for c in 0..3 {
                    sum[c] += p[c] * w;
                }
            }
            out.push(sum.map(|v| v.round().clamp(0.0, 255.0) as u8));
        }
    }
    out
}
