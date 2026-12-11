use super::*;

use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};

fn temp_path(name: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, AtomicOrdering::SeqCst);
    std::env::temp_dir().join(format!("aktar-gif-core-{}-{n}-{name}.gif", std::process::id()))
}

/// A solid RGBA frame with a `size` square of `color` at `(x, y)`.
fn frame(w: u32, h: u32, background: [u8; 3], square: Option<(u32, u32, u32, [u8; 3])>) -> Vec<u8> {
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let mut c = background;
            if let Some((sx, sy, size, color)) = square {
                if x >= sx && x < sx + size && y >= sy && y < sy + size {
                    c = color;
                }
            }
            pixels.extend_from_slice(&[c[0], c[1], c[2], 255]);
        }
    }
    pixels
}

struct Decoded {
    width: u16,
    height: u16,
    frames: Vec<DecodedFrame>,
    repeat: gif::Repeat,
}

struct DecodedFrame {
    delay: u16,
    left: u16,
    top: u16,
    width: u16,
    height: u16,
    transparent: Option<u8>,
    /// The canvas after this frame, RGB.
    canvas: Vec<[u8; 3]>,
}

fn decode(path: &Path) -> Decoded {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::Indexed);
    let mut decoder = options.read_info(File::open(path).unwrap()).unwrap();
    let width = decoder.width();
    let height = decoder.height();
    let global = decoder.global_palette().map(|p| p.to_vec());
    let mut canvas = vec![[0u8; 3]; usize::from(width) * usize::from(height)];
    let mut frames = Vec::new();
    while let Some(f) = decoder.read_next_frame().unwrap() {
        let palette = f.palette.clone().or_else(|| global.clone()).unwrap();
        for row in 0..usize::from(f.height) {
            for col in 0..usize::from(f.width) {
                let index = f.buffer[row * usize::from(f.width) + col];
                if Some(index) == f.transparent {
                    continue;
                }
                let i = usize::from(index) * 3;
                let x = usize::from(f.left) + col;
                let y = usize::from(f.top) + row;
                canvas[y * usize::from(width) + x] = [palette[i], palette[i + 1], palette[i + 2]];
            }
        }
        frames.push(DecodedFrame {
            delay: f.delay,
            left: f.left,
            top: f.top,
            width: f.width,
            height: f.height,
            transparent: f.transparent,
            canvas: canvas.clone(),
        });
    }
    let repeat = decoder.repeat();
    Decoded { width, height, frames, repeat }
}

fn options(quality: Quality) -> GifOptions {
    GifOptions { fps: 10, max_width: 0, quality, loop_forever: true, max_bytes: 0 }
}

#[test]
fn output_size_keeps_the_aspect_ratio_and_never_upscales() {
    assert_eq!(output_size(1920, 1080, 960), (960, 540));
    assert_eq!(output_size(1920, 1080, 0), (1920, 1080));
    assert_eq!(output_size(640, 480, 960), (640, 480));
    assert_eq!(output_size(1000, 333, 480), (480, 160));
    assert_eq!(output_size(5000, 1, 480), (480, 1));
}

#[test]
fn delays_add_up_to_the_video_length() {
    for fps in FRAME_RATES {
        let path = temp_path("length");
        let mut encoder =
            GifEncoder::create(&path, 32, 24, PixelFormat::Rgba, GifOptions { fps, ..options(Quality::Standard) })
                .unwrap();
        // A 60 fps source of 7.37 s where every frame differs.
        let mut t = 0u64;
        let mut n = 0u32;
        while t < 7370 {
            let shade = (n * 37 % 250) as u8;
            encoder.add_frame(&frame(32, 24, [shade, 0, 255 - shade], None), 0, t).unwrap();
            n += 1;
            t = u64::from(n) * 1000 / 60;
        }
        let summary = encoder.finish(7370).unwrap();
        // Exact, unless the last frame came less than 20 ms before the end
        // (no frame is shorter than that).
        assert!((7370..=7390).contains(&summary.duration_ms), "{fps} fps: {}", summary.duration_ms);
        let decoded = decode(&path);
        let total: u64 = decoded.frames.iter().map(|f| u64::from(f.delay)).sum();
        assert_eq!(total * 10, summary.duration_ms, "{fps} fps");
        // Sampled at the frame rate: about fps frames a second.
        let expected = (7.37 * f64::from(fps)).round() as i64;
        assert!((decoded.frames.len() as i64 - expected).abs() <= 1, "{fps} fps: {}", decoded.frames.len());
        // Every delay is the frame interval, give or take the rounding.
        let interval = 100.0 / f64::from(fps);
        for f in &decoded.frames[..decoded.frames.len() - 1] {
            // 25 fps from 60 fps frames can't be even: 50, 83, 133, ...
            let slack = if 60 % fps == 0 { 1.0 } else { 2.0 };
            assert!((f64::from(f.delay) - interval).abs() <= slack, "{fps} fps: delay {}", f.delay);
        }
        std::fs::remove_file(&path).ok();
    }
}

#[test]
fn a_still_screen_is_one_frame() {
    let path = temp_path("still");
    let mut encoder = GifEncoder::create(&path, 64, 48, PixelFormat::Rgba, options(Quality::Standard)).unwrap();
    let still = frame(64, 48, [20, 120, 220], Some((5, 5, 10, [250, 250, 250])));
    for i in 0..50 {
        encoder.add_frame(&still, 0, i * 100).unwrap();
    }
    let summary = encoder.finish(5000).unwrap();
    assert_eq!(summary.frames, 1);
    let decoded = decode(&path);
    assert_eq!(decoded.frames.len(), 1);
    assert_eq!(decoded.frames[0].delay, 500);
    std::fs::remove_file(&path).ok();
}

#[test]
fn small_noise_counts_as_unchanged() {
    let path = temp_path("noise");
    let mut encoder = GifEncoder::create(&path, 16, 16, PixelFormat::Rgba, options(Quality::Standard)).unwrap();
    encoder.add_frame(&frame(16, 16, [100, 100, 100], None), 0, 0).unwrap();
    encoder.add_frame(&frame(16, 16, [102, 99, 101], None), 0, 100).unwrap();
    let summary = encoder.finish(200).unwrap();
    assert_eq!(summary.frames, 1);
    std::fs::remove_file(&path).ok();
}

#[test]
fn changed_frames_are_cropped_with_unchanged_pixels_transparent() {
    for quality in [Quality::Standard, Quality::High] {
        let path = temp_path("diff");
        let mut encoder = GifEncoder::create(&path, 100, 80, PixelFormat::Rgba, options(quality)).unwrap();
        let bg = [30, 30, 30];
        let one = frame(100, 80, bg, Some((10, 10, 8, [255, 0, 0])));
        // The square moves right by 4: the change spans x 10..22, y 10..18.
        let two = frame(100, 80, bg, Some((14, 10, 8, [255, 0, 0])));
        encoder.add_frame(&one, 0, 0).unwrap();
        encoder.add_frame(&two, 0, 100).unwrap();
        encoder.finish(200).unwrap();
        let decoded = decode(&path);
        assert_eq!(decoded.frames.len(), 2);
        let first = &decoded.frames[0];
        assert_eq!((first.left, first.top, first.width, first.height), (0, 0, 100, 80));
        let second = &decoded.frames[1];
        assert_eq!((second.left, second.top, second.width, second.height), (10, 10, 12, 8), "{quality:?}");
        assert!(second.transparent.is_some(), "{quality:?}");
        // The picture after the second frame is the second source frame.
        for y in 0..80usize {
            for x in 0..100usize {
                let inside = (14..22).contains(&x) && (10..18).contains(&y);
                let want = if inside { [255, 0, 0] } else { bg };
                let got = second.canvas[y * 100 + x];
                for c in 0..3 {
                    assert!(got[c].abs_diff(want[c]) <= 4, "{quality:?} ({x}, {y}): {got:?} vs {want:?}");
                }
            }
        }
        std::fs::remove_file(&path).ok();
    }
}

#[test]
fn few_colors_come_out_exact() {
    let path = temp_path("exact");
    let mut encoder = GifEncoder::create(&path, 40, 40, PixelFormat::Rgba, options(Quality::Standard)).unwrap();
    let colors = [[255, 255, 255], [0, 0, 0], [0, 122, 255], [255, 59, 48]];
    let mut pixels = Vec::new();
    for y in 0..40 {
        for _x in 0..40 {
            let c = colors[y / 10];
            pixels.extend_from_slice(&[c[0], c[1], c[2], 255]);
        }
    }
    encoder.add_frame(&pixels, 0, 0).unwrap();
    encoder.finish(100).unwrap();
    let decoded = decode(&path);
    for y in 0..40 {
        assert_eq!(decoded.frames[0].canvas[y * 40 + 3], colors[y / 10]);
    }
    std::fs::remove_file(&path).ok();
}

#[test]
fn bgra_and_strides_are_read() {
    let path = temp_path("bgra");
    let mut encoder = GifEncoder::create(&path, 4, 2, PixelFormat::Bgra, options(Quality::Standard)).unwrap();
    // Rows of 4 BGRA pixels padded to 20 bytes: pure blue (B first).
    let mut pixels = Vec::new();
    for _ in 0..2 {
        for _ in 0..4 {
            pixels.extend_from_slice(&[255, 0, 0, 255]);
        }
        pixels.extend_from_slice(&[9, 9, 9, 9]);
    }
    encoder.add_frame(&pixels, 20, 0).unwrap();
    encoder.finish(100).unwrap();
    let decoded = decode(&path);
    assert_eq!(decoded.frames[0].canvas[0], [0, 0, 255]);
    assert_eq!(decoded.frames[0].canvas[7], [0, 0, 255]);
    std::fs::remove_file(&path).ok();
}

#[test]
fn short_frames_are_refused() {
    let path = temp_path("short");
    let mut encoder = GifEncoder::create(&path, 4, 4, PixelFormat::Rgba, options(Quality::Standard)).unwrap();
    let error = encoder.add_frame(&[0; 10], 0, 0).unwrap_err();
    assert_eq!(error, GifError::FrameTooSmall { expected: 64, actual: 10 });
}

#[test]
fn scaled_down_to_the_maximum_width() {
    let path = temp_path("scaled");
    let opts = GifOptions { max_width: 50, ..options(Quality::Standard) };
    let mut encoder = GifEncoder::create(&path, 200, 100, PixelFormat::Rgba, opts).unwrap();
    assert_eq!((encoder.output_width(), encoder.output_height()), (50, 25));
    // Left half black, right half white: the halves stay apart.
    let mut pixels = Vec::new();
    for _y in 0..100 {
        for x in 0..200 {
            let v = if x < 100 { 0 } else { 255 };
            pixels.extend_from_slice(&[v, v, v, 255]);
        }
    }
    encoder.add_frame(&pixels, 0, 0).unwrap();
    let summary = encoder.finish(100).unwrap();
    assert_eq!((summary.width, summary.height), (50, 25));
    let decoded = decode(&path);
    assert_eq!((decoded.width, decoded.height), (50, 25));
    assert_eq!(decoded.frames[0].canvas[10 * 50 + 10], [0, 0, 0]);
    assert_eq!(decoded.frames[0].canvas[10 * 50 + 40], [255, 255, 255]);
    std::fs::remove_file(&path).ok();
}

#[test]
fn area_averaging_mixes_covered_pixels() {
    // 4 pixels into 2: each output is the mean of two.
    let pixels = [0, 0, 0, 255, 200, 200, 200, 255, 100, 100, 100, 255, 100, 100, 100, 255];
    let out = resize::to_rgb(&pixels, 16, 4, 1, 2, 1, false);
    assert_eq!(out, vec![[100, 100, 100], [100, 100, 100]]);
    // 3 into 2: the middle pixel is shared half and half.
    let pixels = [0, 0, 0, 255, 90, 90, 90, 255, 180, 180, 180, 255];
    let out = resize::to_rgb(&pixels, 12, 3, 1, 2, 1, false);
    assert_eq!(out, vec![[30, 30, 30], [150, 150, 150]]);
}

#[test]
fn the_loop_flag_is_written_only_when_looping() {
    for loop_forever in [true, false] {
        let path = temp_path("loop");
        let opts = GifOptions { loop_forever, ..options(Quality::Standard) };
        let mut encoder = GifEncoder::create(&path, 8, 8, PixelFormat::Rgba, opts).unwrap();
        encoder.add_frame(&frame(8, 8, [1, 2, 3], None), 0, 0).unwrap();
        encoder.finish(100).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let has_netscape = bytes.windows(11).any(|w| w == b"NETSCAPE2.0");
        assert_eq!(has_netscape, loop_forever);
        let decoded = decode(&path);
        if loop_forever {
            assert_eq!(decoded.repeat, gif::Repeat::Infinite);
        }
        std::fs::remove_file(&path).ok();
    }
}

#[test]
fn the_size_cap_stops_and_removes_the_file() {
    let path = temp_path("cap");
    let opts = GifOptions { max_bytes: 2_000, ..options(Quality::High) };
    let mut encoder = GifEncoder::create(&path, 64, 64, PixelFormat::Rgba, opts).unwrap();
    let mut result = Ok(true);
    for i in 0..40u32 {
        // Noisy frames that don't compress.
        let pixels: Vec<u8> = (0..64 * 64 * 4).map(|p: u32| (p.wrapping_mul(2654435761).wrapping_add(i * 977) >> 13) as u8).collect();
        result = encoder.add_frame(&pixels, 0, u64::from(i) * 100);
        if result.is_err() {
            break;
        }
    }
    let error = match result {
        Err(e) => {
            drop(encoder);
            e
        }
        Ok(_) => encoder.finish(4000).unwrap_err(),
    };
    assert_eq!(error, GifError::TooLarge { limit_bytes: 2_000 });
    assert!(!path.exists());
}

#[test]
fn cancelling_stops_and_removes_the_file() {
    let path = temp_path("cancel");
    let mut encoder = GifEncoder::create(&path, 8, 8, PixelFormat::Rgba, options(Quality::Standard)).unwrap();
    let flag = encoder.cancel_flag();
    encoder.add_frame(&frame(8, 8, [0, 0, 0], None), 0, 0).unwrap();
    flag.cancel();
    assert_eq!(encoder.add_frame(&frame(8, 8, [9, 9, 9], None), 0, 100), Err(GifError::Cancelled));
    assert_eq!(encoder.finish(200).unwrap_err(), GifError::Cancelled);
    assert!(!path.exists());
}

#[test]
fn dropping_an_unfinished_encoder_removes_the_file() {
    let path = temp_path("drop");
    let mut encoder = GifEncoder::create(&path, 8, 8, PixelFormat::Rgba, options(Quality::Standard)).unwrap();
    encoder.add_frame(&frame(8, 8, [0, 0, 0], None), 0, 0).unwrap();
    assert!(path.exists());
    drop(encoder);
    assert!(!path.exists());
}

#[test]
fn no_frames_is_an_error() {
    let path = temp_path("empty");
    let encoder = GifEncoder::create(&path, 8, 8, PixelFormat::Rgba, options(Quality::Standard)).unwrap();
    assert_eq!(encoder.finish(1000).unwrap_err(), GifError::NoFrames);
    assert!(!path.exists());
}

#[test]
fn timestamps_start_at_the_first_frame() {
    let path = temp_path("origin");
    let mut encoder = GifEncoder::create(&path, 8, 8, PixelFormat::Rgba, options(Quality::Standard)).unwrap();
    encoder.add_frame(&frame(8, 8, [0, 0, 0], None), 0, 5_000).unwrap();
    encoder.add_frame(&frame(8, 8, [200, 0, 0], None), 0, 5_500).unwrap();
    let summary = encoder.finish(6_000).unwrap();
    assert_eq!(summary.duration_ms, 1_000);
    let decoded = decode(&path);
    assert_eq!(decoded.frames.iter().map(|f| f.delay).collect::<Vec<_>>(), vec![50, 50]);
    std::fs::remove_file(&path).ok();
}

#[test]
fn sampling_skips_frames_between_samples() {
    let mut sampler = timing::Sampler::new(15);
    let mut taken = Vec::new();
    let mut last_cs = None;
    for n in 0..120u64 {
        let t = n * 1000 / 60;
        if sampler.wants(t, last_cs) {
            sampler.took(t);
            last_cs = Some(timing::centiseconds(t));
            taken.push(t);
        }
    }
    // 2 s at 15 fps.
    assert_eq!(taken.len(), 30);
    assert_eq!(&taken[..4], &[0, 66, 133, 200]);
}

/// Frames taken by a fresh sampler at `fps` from a `source_fps` video of
/// `seconds` (timestamps in whole milliseconds, as decoders give them).
fn sampled(fps: u32, source_fps: u64, seconds: u64) -> usize {
    let mut sampler = timing::Sampler::new(fps);
    let mut last_cs = None;
    let mut taken = 0;
    for n in 0..source_fps * seconds {
        let t = n * 1000 / source_fps;
        if sampler.wants(t, last_cs) {
            sampler.took(t);
            last_cs = Some(timing::centiseconds(t));
            taken += 1;
        }
    }
    taken
}

#[test]
fn sampling_keeps_the_frame_rate_when_it_does_not_divide_the_source() {
    // 30 fps to 25 fps: rounding the slot up skipped slots (20 fps, 1300
    // frames for 65 s); every slot is filled.
    assert_eq!(sampled(25, 30, 65), 1625);
    assert_eq!(sampled(20, 30, 10), 200);
    assert_eq!(sampled(15, 60, 10), 150);
    assert_eq!(sampled(24, 25, 10), 240);
    assert_eq!(sampled(10, 24, 10), 100);
    // Never more than the source has.
    assert_eq!(sampled(30, 24, 10), 240);
}

#[test]
fn delays_never_drop_below_the_minimum_and_split_when_too_long() {
    assert_eq!(timing::delays(10, 10), vec![2]);
    assert_eq!(timing::delays(0, 7), vec![7]);
    assert_eq!(timing::delays(0, 100_000), vec![60_000, 40_000]);
    assert_eq!(timing::centiseconds(66), 7);
    assert_eq!(timing::centiseconds(133), 13);
    assert_eq!(timing::centiseconds(64), 6);
}

#[test]
fn a_very_long_still_frame_is_split() {
    let path = temp_path("long");
    let mut encoder = GifEncoder::create(&path, 4, 4, PixelFormat::Rgba, options(Quality::Standard)).unwrap();
    encoder.add_frame(&frame(4, 4, [5, 5, 5], None), 0, 0).unwrap();
    let summary = encoder.finish(1_000_000).unwrap();
    assert_eq!(summary.duration_ms, 1_000_000);
    let decoded = decode(&path);
    let total: u64 = decoded.frames.iter().map(|f| u64::from(f.delay)).sum();
    assert_eq!(total, 100_000);
    std::fs::remove_file(&path).ok();
}

#[test]
fn a_scene_change_gets_its_own_palette() {
    let path = temp_path("scene");
    let mut encoder = GifEncoder::create(&path, 32, 32, PixelFormat::Rgba, options(Quality::Standard)).unwrap();
    encoder.add_frame(&frame(32, 32, [0, 0, 0], Some((0, 0, 16, [255, 255, 255]))), 0, 0).unwrap();
    // A whole new picture in colors the first palette doesn't have.
    encoder.add_frame(&frame(32, 32, [0, 160, 0], Some((8, 8, 8, [200, 0, 200]))), 0, 100).unwrap();
    encoder.finish(200).unwrap();
    let decoded = decode(&path);
    let canvas = &decoded.frames[1].canvas;
    assert_eq!(canvas[0], [0, 160, 0]);
    assert_eq!(canvas[10 * 32 + 10], [200, 0, 200]);
    std::fs::remove_file(&path).ok();
}

#[test]
fn palette_mapping_keeps_the_palette_order() {
    let palette = vec![[10, 20, 30], [250, 0, 0], [0, 250, 0], [0, 0, 250]];
    let pixels = vec![[0, 0, 250], [250, 0, 0], [10, 20, 30], [0, 250, 0]];
    assert_eq!(map_to_palette(&pixels, 4, 1, &palette, false), vec![3, 1, 0, 2]);
}

#[test]
fn changed_rect_bounds_every_change() {
    let mut changed = vec![false; 20];
    assert_eq!(changed_rect(&changed, 5), None);
    changed[6] = true; // (1, 1)
    changed[13] = true; // (3, 2)
    assert_eq!(changed_rect(&changed, 5), Some((1, 1, 4, 3)));
}

/// `cargo test --release -- --ignored --nocapture speed`: how long a
/// 10 s 1080p screen-like clip takes at each quality.
#[test]
#[ignore]
fn speed() {
    for quality in [Quality::Standard, Quality::High] {
        let path = temp_path("speed");
        let opts = GifOptions { fps: 15, max_width: 960, quality, loop_forever: true, max_bytes: 0 };
        let mut encoder = GifEncoder::create(&path, 1920, 1080, PixelFormat::Bgra, opts).unwrap();
        let started = std::time::Instant::now();
        // A gradient background with a window that moves and a growing text-like band.
        for n in 0..150u32 {
            let mut pixels = Vec::with_capacity(1920 * 1080 * 4);
            for y in 0..1080u32 {
                for x in 0..1920u32 {
                    let in_window = (200 + n * 4..900 + n * 4).contains(&x) && (200..700).contains(&y);
                    let text = y > 800 && y < 820 && x < n * 12 && (x / 7) % 3 != 0;
                    let c = if text {
                        [20, 20, 20]
                    } else if in_window {
                        [245, 245, 245]
                    } else {
                        [(x / 8) as u8, (y / 5) as u8, 160]
                    };
                    pixels.extend_from_slice(&[c[2], c[1], c[0], 255]);
                }
            }
            encoder.add_frame(&pixels, 0, u64::from(n) * 1000 / 15).unwrap();
        }
        let summary = encoder.finish(10_000).unwrap();
        println!("{quality:?}: {:?}, {} bytes, {} frames", started.elapsed(), summary.bytes, summary.frames);
        std::fs::remove_file(&path).ok();
    }
}
