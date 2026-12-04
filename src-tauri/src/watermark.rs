//! A text or logo drawn on photos before they're uploaded, per destination,
//! as part of image processing (`ImageProcessing::watermark`), like the Mac
//! app's Watermark.swift. The spec is the Mac repo's docs/watermark.md.
//!
//! The text is set in Inter SemiBold, bundled (resources/fonts, SIL Open
//! Font License 1.1), so it looks the same on every PC. The logo is a PNG
//! kept on this device only: `Watermarks/<destination id>.png` in the app's
//! data folder. It's never uploaded or transferred.

use std::path::{Path, PathBuf};

use ab_glyph::{Font, FontRef, Glyph, PxScale, ScaleFont};
use image::imageops::FilterType;
use image::{DynamicImage, GrayImage, ImageDecoder, ImageFormat, ImageReader, RgbaImage};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::t;

pub const OPACITY_OPTIONS: [u8; 4] = [30, 50, 80, 100];
pub const SCALE_OPTIONS: [u8; 3] = [10, 20, 30];
pub const MAX_TEXT_LENGTH: usize = 100;
/// A logo is stored at most this many pixels on its longest side.
pub const LOGO_MAX_SIDE: u32 = 1024;

/// Inter SemiBold, under the SIL Open Font License 1.1. The license asks
/// for its text to travel with the font, so it's kept in the binary next
/// to it (and in THIRD_PARTY_NOTICES.md).
const FONT: &[u8] = include_bytes!("../resources/fonts/Inter-SemiBold.ttf");
#[used]
static FONT_LICENSE: &str = include_str!("../resources/fonts/Inter-OFL.txt");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WatermarkPosition {
    TopLeft,
    TopRight,
    BottomLeft,
    #[default]
    BottomRight,
    Center,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Watermark {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// True when a logo is set; its file is kept on this device.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logo: Option<bool>,
    pub position: WatermarkPosition,
    /// Percent, one of `OPACITY_OPTIONS`.
    pub opacity: u8,
    /// The mark's width as a percent of the photo's, one of `SCALE_OPTIONS`.
    pub scale: u8,
}

impl Default for Watermark {
    fn default() -> Self {
        Watermark { text: None, logo: None, position: WatermarkPosition::BottomRight, opacity: 50, scale: 20 }
    }
}

/// The option closest to `value` (the first of two as close).
pub fn nearest(value: i64, options: &[u8]) -> u8 {
    options.iter().copied().min_by_key(|option| (i64::from(*option) - value).unsigned_abs()).unwrap_or(options[0])
}

/// Lenient, as on the Mac: an unknown position is bottom right, an opacity
/// or scale outside the options goes to the nearest one. Anything but an
/// object doesn't read.
impl<'de> Deserialize<'de> for Watermark {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        let object = value.as_object().ok_or_else(|| serde::de::Error::custom("a watermark is an object"))?;
        let integer = |key: &str| {
            let number = object.get(key)?.as_number()?;
            number.as_i64().or_else(|| number.as_f64().filter(|float| float.is_finite()).map(|float| float.round() as i64))
        };
        Ok(Watermark {
            text: object.get("text").and_then(Value::as_str).map(str::to_string),
            logo: object.get("logo").and_then(Value::as_bool),
            position: object
                .get("position")
                .filter(|value| value.is_string())
                .and_then(|value| serde_json::from_value(value.clone()).ok())
                .unwrap_or_default(),
            opacity: nearest(integer("opacity").unwrap_or(50), &OPACITY_OPTIONS),
            scale: nearest(integer("scale").unwrap_or(20), &SCALE_OPTIONS),
        })
    }
}

/// For `ImageProcessing::watermark`: one that doesn't read, or has neither
/// text nor a logo, is off; the rest of the processing still applies.
pub fn lenient<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Watermark>, D::Error> {
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| serde_json::from_value::<Watermark>(value).ok()).filter(|watermark| !watermark.is_empty()))
}

/// Where a mark goes, top-left origin (as `image` stores pixels).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Watermark {
    /// The text trimmed, at most 100 characters; none when empty.
    pub fn clean_text(&self) -> Option<String> {
        let trimmed = self.text.as_deref().unwrap_or("").trim();
        (!trimmed.is_empty()).then(|| trimmed.chars().take(MAX_TEXT_LENGTH).collect())
    }

    /// Neither text nor a logo: off.
    pub fn is_empty(&self) -> bool {
        self.clean_text().is_none() && self.logo != Some(true)
    }

    /// Where a `mark_width` x `mark_height` mark goes in an `image_width` x
    /// `image_height` photo: 3% of its shorter side from the edges.
    pub fn frame(mark_width: f64, mark_height: f64, image_width: f64, image_height: f64, position: WatermarkPosition) -> Frame {
        let margin = image_width.min(image_height) * 0.03;
        let (x, y) = match position {
            WatermarkPosition::TopLeft => (margin, margin),
            WatermarkPosition::TopRight => (image_width - margin - mark_width, margin),
            WatermarkPosition::BottomLeft => (margin, image_height - margin - mark_height),
            WatermarkPosition::BottomRight => (image_width - margin - mark_width, image_height - margin - mark_height),
            WatermarkPosition::Center => ((image_width - mark_width) / 2.0, (image_height - mark_height) / 2.0),
        };
        Frame { x, y, width: mark_width, height: mark_height }
    }

    /// `image` with the mark drawn on it; none when it couldn't be drawn
    /// (a logo watermark without its file, say). `logo` is used when the
    /// logo is on. The result is 8 bits per channel, with alpha only when
    /// `image` had it.
    pub fn draw(&self, image: &DynamicImage, logo: Option<&DynamicImage>) -> Option<DynamicImage> {
        let (width, height) = (image.width(), image.height());
        if width == 0 || height == 0 {
            return None;
        }
        let mut canvas = image.to_rgba8();
        let (w, h) = (f64::from(width), f64::from(height));
        let opacity = f32::from(self.opacity) / 100.0;
        let fraction = f64::from(self.scale) / 100.0;
        if let Some(logo) = logo.filter(|logo| self.logo == Some(true) && logo.width() > 0 && logo.height() > 0) {
            let ratio = f64::from(logo.height()) / f64::from(logo.width());
            let mut mark_width = w * fraction;
            let mut mark_height = mark_width * ratio;
            if mark_height > h * fraction {
                mark_height = h * fraction;
                mark_width = mark_height / ratio;
            }
            let frame = Self::frame(mark_width, mark_height, w, h, self.position);
            let scaled = logo.resize_exact(
                (mark_width.round() as u32).max(1),
                (mark_height.round() as u32).max(1),
                FilterType::Lanczos3,
            );
            let scaled = scaled.to_rgba8();
            let (left, top) = (frame.x.round() as i64, frame.y.round() as i64);
            for (x, y, pixel) in scaled.enumerate_pixels() {
                let [r, g, b, a] = pixel.0;
                let alpha = f32::from(a) / 255.0 * opacity;
                blend(&mut canvas, left + i64::from(x), top + i64::from(y), [r, g, b], alpha);
            }
        } else {
            let text = self.clean_text()?;
            draw_text(&mut canvas, &text, fraction, opacity, self.position)?;
        }
        Some(if image.color().has_alpha() {
            DynamicImage::ImageRgba8(canvas)
        } else {
            DynamicImage::ImageRgb8(DynamicImage::ImageRgba8(canvas).to_rgb8())
        })
    }
}

/// `color` at `alpha` over the pixel at `x`, `y`, if it's in the image.
fn blend(canvas: &mut RgbaImage, x: i64, y: i64, color: [u8; 3], alpha: f32) {
    let (Ok(x), Ok(y)) = (u32::try_from(x), u32::try_from(y)) else { return };
    if x >= canvas.width() || y >= canvas.height() || alpha <= 0.0 {
        return;
    }
    let pixel = canvas.get_pixel_mut(x, y);
    let below = f32::from(pixel.0[3]) / 255.0;
    let out = alpha + below * (1.0 - alpha);
    if out <= 0.0 {
        return;
    }
    for (channel, value) in pixel.0.iter_mut().take(3).enumerate() {
        let mixed = (f32::from(color[channel]) * alpha + f32::from(*value) * below * (1.0 - alpha)) / out;
        *value = mixed.round().clamp(0.0, 255.0) as u8;
    }
    pixel.0[3] = (out * 255.0).round().clamp(0.0, 255.0) as u8;
}

/// The glyphs of `text` on one line from x = 0, the baseline at y = 0, and
/// the line's width. Characters the font lacks are left out.
fn layout(font: &FontRef<'_>, scale: PxScale, text: &str) -> (Vec<Glyph>, f32) {
    let scaled = font.as_scaled(scale);
    let mut glyphs = Vec::new();
    let mut caret = 0.0f32;
    let mut previous = None;
    for character in text.chars().filter(|character| !character.is_control()) {
        let id = font.glyph_id(character);
        if id.0 == 0 && !character.is_whitespace() {
            continue;
        }
        if let Some(previous) = previous {
            caret += scaled.kern(previous, id);
        }
        glyphs.push(id.with_scale_and_position(scale, ab_glyph::point(caret, 0.0)));
        caret += scaled.h_advance(id);
        previous = Some(id);
    }
    (glyphs, caret)
}

/// The scale whose em is `size` pixels, as a font size is on the Mac.
fn em_scale(font: &FontRef<'_>, size: f32) -> PxScale {
    let units = font.units_per_em().unwrap_or(1000.0);
    PxScale::from(size * font.height_unscaled() / units)
}

/// White text, `fraction` of the photo wide but at most 8% of its height,
/// with a soft dark shadow so it reads on light and dark photos.
fn draw_text(canvas: &mut RgbaImage, text: &str, fraction: f64, opacity: f32, position: WatermarkPosition) -> Option<()> {
    let font = FontRef::try_from_slice(FONT).ok()?;
    let (w, h) = (f64::from(canvas.width()), f64::from(canvas.height()));
    let (_, measured) = layout(&font, em_scale(&font, 100.0), text);
    if measured <= 0.0 {
        return None;
    }
    let size = (100.0 * (w * fraction) / f64::from(measured)).min(h * 0.08) as f32;
    let scale = em_scale(&font, size);
    let scaled = font.as_scaled(scale);
    let (ascent, descent) = (scaled.ascent(), -scaled.descent());
    let (glyphs, line_width) = layout(&font, scale, text);
    let frame = Watermark::frame(f64::from(line_width), f64::from(ascent + descent), w, h, position);
    let (origin_x, baseline) = (frame.x as f32, frame.y as f32 + ascent);

    // The text's coverage in a region with room for the shadow around it.
    let blur = size * 0.25;
    let offset = size * 0.04;
    let pad = (blur * 1.5 + offset).ceil() + 2.0;
    let left = (frame.x as f32 - pad).floor().max(0.0) as u32;
    let top = (frame.y as f32 - pad).floor().max(0.0) as u32;
    let right = ((frame.x + frame.width) as f32 + pad).ceil().min(w as f32) as u32;
    let bottom = ((frame.y + frame.height) as f32 + pad).ceil().min(h as f32) as u32;
    if right <= left || bottom <= top {
        return None;
    }
    let mut mask = GrayImage::new(right - left, bottom - top);
    for glyph in glyphs {
        let mut glyph = glyph;
        glyph.position = ab_glyph::point(origin_x + glyph.position.x, baseline);
        let Some(outlined) = font.outline_glyph(glyph) else { continue };
        let bounds = outlined.px_bounds();
        outlined.draw(|gx, gy, coverage| {
            let x = bounds.min.x as i64 + i64::from(gx) - i64::from(left);
            let y = bounds.min.y as i64 + i64::from(gy) - i64::from(top);
            if let (Ok(x), Ok(y)) = (u32::try_from(x), u32::try_from(y)) {
                if x < mask.width() && y < mask.height() {
                    let value = (coverage.clamp(0.0, 1.0) * 255.0).round() as u8;
                    let pixel = mask.get_pixel_mut(x, y);
                    pixel.0[0] = pixel.0[0].max(value);
                }
            }
        });
    }
    // Black at 60%, blurred and a little lower, under the text.
    let shadow = image::imageops::blur(&mask, (blur / 2.0).max(0.5));
    let shift = offset.round() as i64;
    for y in 0..mask.height() {
        for x in 0..mask.width() {
            let text_alpha = f32::from(mask.get_pixel(x, y).0[0]) / 255.0;
            let shadow_alpha = u32::try_from(i64::from(y) - shift)
                .ok()
                .filter(|&row| row < shadow.height())
                .map_or(0.0, |row| f32::from(shadow.get_pixel(x, row).0[0]) / 255.0 * 0.6);
            // The text over its shadow, then that over the photo.
            let alpha = text_alpha + shadow_alpha * (1.0 - text_alpha);
            if alpha <= 0.0 {
                continue;
            }
            let white = (255.0 * text_alpha / alpha).round().clamp(0.0, 255.0) as u8;
            blend(canvas, i64::from(left + x), i64::from(top + y), [white, white, white], alpha * opacity);
        }
    }
    Some(())
}

// MARK: - Logo

/// Where `destination_id`'s logo is kept, in the app's data folder. None
/// for an ID that isn't one this app makes (it names a file).
pub fn logo_path(data_dir: &Path, destination_id: &str) -> Option<PathBuf> {
    let valid = !destination_id.is_empty() && destination_id.chars().all(|character| character.is_ascii_alphanumeric() || character == '-');
    valid.then(|| data_dir.join("Watermarks").join(format!("{destination_id}.png")))
}

/// The data folder `logo_path` takes.
pub fn data_dir(app: &tauri::AppHandle) -> Option<PathBuf> {
    use tauri::Manager;
    app.path().app_data_dir().ok()
}

/// The logo saved at `path`, if there is one that reads.
pub fn load_logo(path: &Path) -> Option<DynamicImage> {
    let reader = ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    let decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if !crate::image_processing::within_pixel_limit(width, height) {
        return None;
    }
    DynamicImage::from_decoder(decoder).ok()
}

/// A PNG or JPEG as the logo is stored: upright, at most 1024 pixels on its
/// longest side, as PNG. The error is the message to show.
pub fn normalized_logo(data: &[u8]) -> Result<Vec<u8>, String> {
    let unreadable = || t!("That image couldn't be read. Choose a PNG or JPEG.");
    let reader = ImageReader::new(std::io::Cursor::new(data)).with_guessed_format().map_err(|_| unreadable())?;
    if !matches!(reader.format(), Some(ImageFormat::Png | ImageFormat::Jpeg)) {
        return Err(unreadable());
    }
    let mut decoder = reader.into_decoder().map_err(|_| unreadable())?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || !crate::image_processing::within_pixel_limit(width, height) {
        return Err(unreadable());
    }
    let orientation = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder).map_err(|_| unreadable())?;
    image.apply_orientation(orientation);
    if image.width().max(image.height()) > LOGO_MAX_SIDE {
        image = image.resize(LOGO_MAX_SIDE, LOGO_MAX_SIDE, FilterType::Lanczos3);
    }
    let mut output = Vec::new();
    DynamicImage::ImageRgba8(image.to_rgba8())
        .write_to(&mut std::io::Cursor::new(&mut output), ImageFormat::Png)
        .map_err(|_| unreadable())?;
    Ok(output)
}

/// Saves `png` (from `normalized_logo`) as `destination_id`'s logo, or
/// removes the logo when it's none.
pub fn store_logo(data_dir: &Path, destination_id: &str, png: Option<&[u8]>) -> Result<(), String> {
    let path = logo_path(data_dir, destination_id).ok_or("Not a destination ID")?;
    match png {
        Some(png) => {
            if let Some(folder) = path.parent() {
                std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
            }
            std::fs::write(&path, png).map_err(|error| error.to_string())
        }
        None => match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.to_string()),
            _ => Ok(()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::destinations::{ImageFormat as Format, ImageMetadataPolicy, ImageProcessing};

    #[test]
    fn decoding_is_lenient() {
        let json = r#"{"format":"original","watermark":{"text":"  © Me  ","position":"middle","opacity":45,"scale":99}}"#;
        let processing: ImageProcessing = serde_json::from_str(json).unwrap();
        let watermark = processing.watermark.clone().unwrap();
        assert_eq!(watermark.clean_text().as_deref(), Some("© Me"));
        assert_eq!(watermark.position, WatermarkPosition::BottomRight);
        assert_eq!(watermark.opacity, 50);
        assert_eq!(watermark.scale, 30);
        assert!(processing.is_active());
        let empty: ImageProcessing = serde_json::from_str(r#"{"format":"original","watermark":{"text":" "}}"#).unwrap();
        assert_eq!(empty.watermark, None);
        assert!(!empty.is_active());
        let broken: ImageProcessing = serde_json::from_str(r#"{"format":"webp","watermark":7}"#).unwrap();
        assert_eq!(broken.format, Format::Webp);
        assert_eq!(broken.watermark, None);
        // Written back the way the Mac writes it, unset fields left out.
        let written = serde_json::to_value(Watermark { text: Some("A".into()), ..Watermark::default() }).unwrap();
        assert_eq!(written, serde_json::json!({ "text": "A", "position": "bottomRight", "opacity": 50, "scale": 20 }));
        let long = Watermark { text: Some("x".repeat(150)), ..Watermark::default() };
        assert_eq!(long.clean_text().unwrap().len(), MAX_TEXT_LENGTH);
    }

    #[test]
    fn frames() {
        let frame = Watermark::frame(100.0, 20.0, 1000.0, 500.0, WatermarkPosition::BottomRight);
        assert_eq!(frame, Frame { x: 885.0, y: 465.0, width: 100.0, height: 20.0 });
        let top_left = Watermark::frame(100.0, 20.0, 1000.0, 500.0, WatermarkPosition::TopLeft);
        assert_eq!((top_left.x, top_left.y), (15.0, 15.0));
        let center = Watermark::frame(100.0, 20.0, 1000.0, 500.0, WatermarkPosition::Center);
        assert_eq!((center.x, center.y), (450.0, 240.0));
    }

    fn solid(width: u32, height: u32, gray: u8) -> DynamicImage {
        DynamicImage::ImageRgb8(image::RgbImage::from_pixel(width, height, image::Rgb([gray, gray, gray])))
    }

    /// The mean red value of a region (top-left origin).
    fn brightness(image: &DynamicImage, x: u32, y: u32, width: u32, height: u32) -> f64 {
        let pixels = image.to_rgb8();
        let mut total = 0.0;
        for row in y..y + height {
            for column in x..x + width {
                total += f64::from(pixels.get_pixel(column, row).0[0]);
            }
        }
        total / f64::from(width * height)
    }

    fn mark(logo: bool, text: Option<&str>, position: WatermarkPosition, opacity: u8, scale: u8) -> Watermark {
        Watermark { text: text.map(str::to_string), logo: logo.then_some(true), position, opacity, scale }
    }

    #[test]
    fn draws_the_logo_in_the_corner() {
        let photo = solid(400, 200, 0);
        let logo = solid(100, 50, 255);
        let marked = mark(true, None, WatermarkPosition::BottomRight, 100, 20).draw(&photo, Some(&logo)).unwrap();
        // 20% of 400 = 80 wide, 40 high; margin 6 from the right and bottom.
        assert!(brightness(&marked, 320, 160, 70, 30) > 240.0);
        assert!(brightness(&marked, 10, 10, 50, 50) < 5.0);
        assert!(!marked.color().has_alpha());
        let faint = mark(true, None, WatermarkPosition::BottomRight, 50, 20).draw(&photo, Some(&logo)).unwrap();
        assert!((brightness(&faint, 320, 160, 70, 30) - 128.0).abs() <= 6.0);
    }

    #[test]
    fn draws_text() {
        let photo = solid(800, 400, 0);
        let marked = mark(false, Some("Aktar"), WatermarkPosition::TopLeft, 100, 30).draw(&photo, None).unwrap();
        assert!(brightness(&marked, 12, 12, 240, 30) > 20.0);
        assert!(brightness(&marked, 500, 300, 200, 80) < 5.0);
        assert!(mark(true, None, WatermarkPosition::BottomRight, 50, 20).draw(&photo, None).is_none());
        // Both set: the logo, not the text.
        let logo = solid(10, 10, 255);
        let both = mark(true, Some("Aktar"), WatermarkPosition::TopLeft, 100, 30).draw(&photo, Some(&logo)).unwrap();
        assert!(brightness(&both, 14, 14, 100, 100) > 240.0);
    }

    #[test]
    fn processes_a_png_with_only_a_watermark() {
        let directory = std::env::temp_dir().join(format!("aktar-watermark-test-{}", crate::util::new_id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("shot.png");
        solid(300, 200, 51).save(&path).unwrap();
        let settings = ImageProcessing { watermark: Some(mark(false, Some("Aktar"), WatermarkPosition::BottomRight, 50, 20)), ..ImageProcessing::default() };
        let output = crate::image_processing::process(&path, &settings, ImageMetadataPolicy::KeepAll, None).unwrap().unwrap();
        assert_eq!(output.new_extension, None);
        assert!(output.path.to_string_lossy().ends_with("shot.png"));
        assert_ne!(image::open(&output.path).unwrap().to_rgb8(), solid(300, 200, 51).to_rgb8());
        crate::image_metadata::remove_copy(&output.path);
        assert!(crate::image_processing::process(&path, &ImageProcessing::default(), ImageMetadataPolicy::KeepAll, None).unwrap().is_none());
        // A logo watermark without its file: uploaded as it is.
        let logo_only = ImageProcessing { watermark: Some(mark(true, None, WatermarkPosition::BottomRight, 50, 20)), ..ImageProcessing::default() };
        assert!(crate::image_processing::process(&path, &logo_only, ImageMetadataPolicy::KeepAll, None).unwrap().is_none());
        // ...but a conversion still happens without it.
        let converted = ImageProcessing { format: crate::destinations::ImageFormat::Jpeg, ..logo_only.clone() };
        let output = crate::image_processing::process(&path, &converted, ImageMetadataPolicy::KeepAll, None).unwrap().unwrap();
        assert_eq!(output.new_extension, Some("jpg"));
        crate::image_metadata::remove_copy(&output.path);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn stores_logos() {
        let directory = std::env::temp_dir().join(format!("aktar-watermark-test-{}", crate::util::new_id()));
        assert_eq!(logo_path(&directory, "../x"), None);
        assert_eq!(logo_path(&directory, ""), None);
        let mut jpeg = Vec::new();
        solid(2048, 1024, 200).write_to(&mut std::io::Cursor::new(&mut jpeg), ImageFormat::Jpeg).unwrap();
        let png = normalized_logo(&jpeg).unwrap();
        let stored = image::load_from_memory_with_format(&png, ImageFormat::Png).unwrap();
        assert_eq!((stored.width(), stored.height()), (1024, 512));
        assert!(normalized_logo(b"GIF89a not a logo").is_err());
        store_logo(&directory, "ABC-1", Some(&png)).unwrap();
        let path = logo_path(&directory, "ABC-1").unwrap();
        assert_eq!(load_logo(&path).unwrap().width(), 1024);
        store_logo(&directory, "ABC-1", None).unwrap();
        assert!(!path.exists());
        store_logo(&directory, "ABC-1", None).unwrap();
        let _ = std::fs::remove_dir_all(&directory);
    }
}
