# aktar-gif-core

Animated GIFs for Aktar: RGBA or BGRA frames with timestamps in, a small GIF
file out. It's the encoder behind Record as GIF and Convert to GIF (the Mac
repo's `docs/recording-tools.md`, part 1). Each app decodes the video with
its own platform API and hands the frames to this crate.

- Frame differencing (unchanged pixels transparent, each frame cropped to
  what changed), identical frames merged, delays rounded on the timeline so
  the GIF lasts as long as the video.
- Standard quality: a palette per scene, no dithering. High: a palette per
  frame (k-means) with Floyd-Steinberg dithering.
- A size cap with its own error, cancellation from another thread, and no
  partial file left behind.
- `gif` 0.14 and `quantette` 0.6, both MIT OR Apache-2.0. Never imagequant
  or gifski (GPL).

```rust
use aktar_gif_core::{GifEncoder, GifOptions, PixelFormat, Quality};

let options = GifOptions { fps: 15, max_width: 960, quality: Quality::Standard,
                           loop_forever: true, max_bytes: 100_000_000 };
let mut gif = GifEncoder::create("out.gif", 1920, 1080, PixelFormat::Bgra, options)?;
let cancel = gif.cancel_flag(); // cancel.cancel() from any thread
for (pixels, stride, ms) in frames {
    if gif.wants_frame(ms) {
        gif.add_frame(&pixels, stride, ms)?;
    }
}
let summary = gif.finish(video_length_ms)?;
```

## Shared by three apps

The source of truth is this folder in getaktar/desktop (Windows and Linux),
which uses it directly. The Mac app (UniFFI, the way `crates/sftp-core` is
copied into the Mac repo's `rust/`) and the mobile app (its own Rust module,
the way `modules/aktar-sftp` is built) will wrap it later and keep exact
copies. So the public API stays small and FFI-friendly: plain numbers,
byte slices, a path, simple enums, one error enum and a cancel flag. Change
it here first, keep it stable, then sync the copies.

## Tests

`cargo test` (palettes, differencing, transparency, delays adding up to the
length, the loop flag, the size cap, cancelling).
`cargo test --release -- --ignored --nocapture speed` times a 10 s 1080p clip.
