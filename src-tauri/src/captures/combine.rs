//! Combine and Split (the Mac repo's docs/checks-and-extras.md, part 4).
//!
//! **Combine** puts 2 to 20 images (Recent Captures, the Library, or files
//! dropped on the editor) side by side, stacked or in a grid, with a gap
//! (between them and around them) on a background color, and opens the
//! result in the editor as a new capture: `original.png` is the background
//! alone and every image is an `image` item (a layer the editor can move)
//! whose file is `layers/<id>.png` in the capture's folder.
//!
//! **Split** cuts the editor's export along guides (an even grid to start
//! with, each line dragged where it should be) into parts named
//! `<name> <row>-<column>.png`, uploaded together (one gallery where the
//! destination makes share pages) or saved into a folder.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::document::{Document, Item};
use crate::core::SharedCore;
use crate::t;

pub const MIN_IMAGES: usize = 2;
pub const MAX_IMAGES: usize = 20;
/// The combined canvas's longest side; past it every image is scaled down
/// by the same factor.
pub const MAX_SIDE: u32 = 16_384;
/// Split's most rows and columns.
pub const MAX_PARTS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Layout {
    #[default]
    Horizontal,
    Vertical,
    Grid,
}

/// Top / center / bottom for side by side; left / center / right when
/// stacked; in a grid, both ways inside each cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Align {
    Start,
    #[default]
    Center,
    End,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CombineOptions {
    #[serde(default)]
    pub layout: Layout,
    #[serde(default)]
    pub gap: u32,
    /// `#RRGGBB`.
    #[serde(default = "white")]
    pub background: String,
    #[serde(default)]
    pub align: Align,
}

fn white() -> String {
    "#FFFFFF".into()
}

/// Where each image goes on the combined canvas.
#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    pub width: u32,
    pub height: u32,
    /// x, y, width, height per image, in the order given.
    pub frames: Vec<(u32, u32, u32, u32)>,
}

fn offset(free: u32, align: Align) -> u32 {
    match align {
        Align::Start => 0,
        Align::Center => free / 2,
        Align::End => free,
    }
}

/// The grid's columns for `count` images: as square as it gets, wider
/// than tall.
pub fn grid_columns(count: usize) -> usize {
    (count as f64).sqrt().ceil().max(1.0) as usize
}

/// The layout of images of these sizes (pure, so it's tested as it is).
/// The gap is between the images and around them. Rows of a grid are as
/// tall as their tallest image, columns as wide as their widest.
pub fn layout(sizes: &[(u32, u32)], options: &CombineOptions) -> Placement {
    let gap = options.gap.min(400);
    let count = sizes.len();
    let columns = match options.layout {
        Layout::Horizontal => count.max(1),
        Layout::Vertical => 1,
        Layout::Grid => grid_columns(count),
    };
    let rows = count.div_ceil(columns).max(1);
    let mut column_widths = vec![0u32; columns];
    let mut row_heights = vec![0u32; rows];
    for (index, &(width, height)) in sizes.iter().enumerate() {
        let (row, column) = (index / columns, index % columns);
        column_widths[column] = column_widths[column].max(width);
        row_heights[row] = row_heights[row].max(height);
    }
    let width = column_widths.iter().sum::<u32>() + gap * (columns as u32 + 1);
    let height = row_heights.iter().sum::<u32>() + gap * (rows as u32 + 1);
    let mut frames = Vec::with_capacity(count);
    for (index, &(image_width, image_height)) in sizes.iter().enumerate() {
        let (row, column) = (index / columns, index % columns);
        let cell_x = gap * (column as u32 + 1) + column_widths[..column].iter().sum::<u32>();
        let cell_y = gap * (row as u32 + 1) + row_heights[..row].iter().sum::<u32>();
        let free_x = column_widths[column] - image_width;
        let free_y = row_heights[row] - image_height;
        // Side by side aligns vertically, stacked horizontally, a grid both.
        let (x_align, y_align) = match options.layout {
            Layout::Horizontal => (Align::Start, options.align),
            Layout::Vertical => (options.align, Align::Start),
            Layout::Grid => (options.align, options.align),
        };
        frames.push((cell_x + offset(free_x, x_align), cell_y + offset(free_y, y_align), image_width, image_height));
    }
    Placement { width, height, frames }
}

/// The factor every image is scaled by so the canvas stays within
/// `MAX_SIDE` (1 when it does already).
pub fn fit_scale(sizes: &[(u32, u32)], options: &CombineOptions) -> f64 {
    let placement = layout(sizes, options);
    let longest = placement.width.max(placement.height);
    if longest <= MAX_SIDE {
        1.0
    } else {
        MAX_SIDE as f64 / longest as f64
    }
}

pub fn parse_color(color: &str) -> Option<[u8; 4]> {
    let hex = color.strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    let value = u32::from_str_radix(hex, 16).ok()?;
    Some([(value >> 16) as u8, (value >> 8) as u8, value as u8, 255])
}

/// Where Combine's images come from.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Source {
    /// A capture on this PC, as it is now.
    Capture { id: String },
    /// An upload in the Library: its capture when it's still here, else
    /// the file read through its destination.
    Record { id: String },
    /// A file (dropped on the editor).
    File { path: String },
}

const MAX_DOWNLOAD: u64 = 100 * 1024 * 1024;

/// An image by its bytes, not its name: a download has no extension.
fn read_image(path: &Path) -> Result<image::RgbaImage, image::ImageError> {
    Ok(image::ImageReader::open(path)?.with_guessed_format()?.decode()?.to_rgba8())
}

/// One source's image, decoded.
async fn load(core: &SharedCore, source: &Source, scratch: &Path) -> Result<image::RgbaImage, String> {
    // The name an error gives: the upload's, not its download's.
    let mut shown: Option<String> = None;
    let path: PathBuf = match source {
        Source::Capture { id } => core.captures.current_image(id).ok_or_else(|| t!("This capture is no longer on this PC."))?,
        Source::File { path } => PathBuf::from(path),
        Source::Record { id } => {
            let record = core.history.get(id).ok_or_else(|| t!("This upload is no longer in your history."))?;
            match record.capture_id.as_deref().and_then(|capture| core.captures.current_image(capture)) {
                Some(path) => path,
                None => {
                    let destination = core
                        .destinations
                        .find(Some(&record.destination_id))
                        .filter(|destination| destination.id == record.destination_id)
                        .ok_or_else(|| t!("{0} couldn’t be read: its destination is gone.", record.local_filename))?;
                    let keys = crate::credentials::load(&destination.id).map_err(|error| error.to_string())?;
                    let storage = crate::storage::backend(&destination, &keys).map_err(|error| error.to_string())?;
                    shown = Some(record.local_filename.clone());
                    let target = scratch.join(crate::util::new_id());
                    let found = storage.download(&record.object_key, &target, MAX_DOWNLOAD).await.map_err(|error| format!("{}: {error}", record.local_filename))?;
                    if !found {
                        return Err(t!("{0} is no longer in the bucket.", record.local_filename));
                    }
                    target
                }
            }
        }
    };
    let name = shown.unwrap_or_else(|| path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default());
    tauri::async_runtime::spawn_blocking(move || read_image(&path))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|_| t!("{0} isn’t an image Aktar can read.", name))
}

/// Combine: a new capture from the sources, opened in the editor. Returns
/// its id.
pub async fn combine(core: &SharedCore, sources: &[Source], options: &CombineOptions) -> Result<String, String> {
    if !(MIN_IMAGES..=MAX_IMAGES).contains(&sources.len()) {
        return Err(t!("Choose 2 to 20 images to combine."));
    }
    let background = parse_color(&options.background).ok_or("Not a color")?;
    let scratch = std::env::temp_dir().join(format!("aktar-combine-{}", crate::util::new_id()));
    std::fs::create_dir_all(&scratch).map_err(|error| error.to_string())?;
    let mut images = Vec::with_capacity(sources.len());
    let mut failure = None;
    for source in sources {
        match load(core, source, &scratch).await {
            Ok(image) => images.push(image),
            Err(error) => {
                failure = Some(error);
                break;
            }
        }
    }
    let _ = std::fs::remove_dir_all(&scratch);
    if let Some(error) = failure {
        return Err(error);
    }
    let core = core.clone();
    let options = options.clone();
    let id = tauri::async_runtime::spawn_blocking(move || build(&core, images, &options, background)).await.map_err(|error| error.to_string())??;
    Ok(id)
}

// MARK: - Preview

/// The preview's longest side, and the most sources kept for it.
pub const PREVIEW_SIDE: u32 = 720;
const PREVIEW_CACHE: usize = 24;

/// A source read for the preview: its key, real size and a small copy.
type PreviewImage = (String, (u32, u32), image::RgbaImage);

/// Each source read once for the preview.
static PREVIEW_IMAGES: std::sync::Mutex<Vec<PreviewImage>> = std::sync::Mutex::new(Vec::new());

/// The combined canvas's size and a small picture of it, drawn the way
/// `build` lays it out. `fresh` forgets the sources read before (the
/// dialog was opened again, the captures may have changed).
pub async fn preview(core: &SharedCore, sources: &[Source], options: &CombineOptions, fresh: bool) -> Result<(u32, u32, Vec<u8>), String> {
    if !(MIN_IMAGES..=MAX_IMAGES).contains(&sources.len()) {
        return Err(t!("Choose 2 to 20 images to combine."));
    }
    let background = parse_color(&options.background).ok_or("Not a color")?;
    if fresh {
        PREVIEW_IMAGES.lock().unwrap().clear();
    }
    let mut images = Vec::with_capacity(sources.len());
    for source in sources {
        let key = format!("{source:?}");
        let cached = PREVIEW_IMAGES.lock().unwrap().iter().find(|(known, ..)| *known == key).map(|(_, size, image)| (*size, image.clone()));
        let entry = match cached {
            Some(entry) => entry,
            None => {
                let scratch = std::env::temp_dir().join(format!("aktar-combine-{}", crate::util::new_id()));
                std::fs::create_dir_all(&scratch).map_err(|error| error.to_string())?;
                let loaded = load(core, source, &scratch).await;
                let _ = std::fs::remove_dir_all(&scratch);
                let image = loaded?;
                let size = image.dimensions();
                let small = tauri::async_runtime::spawn_blocking(move || shrink(&image, PREVIEW_SIDE)).await.map_err(|error| error.to_string())?;
                let mut cache = PREVIEW_IMAGES.lock().unwrap();
                if cache.len() >= PREVIEW_CACHE {
                    cache.remove(0);
                }
                cache.push((key, size, small.clone()));
                (size, small)
            }
        };
        images.push(entry);
    }
    let options = options.clone();
    tauri::async_runtime::spawn_blocking(move || render_preview(&images, &options, background)).await.map_err(|error| error.to_string())?
}

/// `image` with its longest side at most `side`.
fn shrink(image: &image::RgbaImage, side: u32) -> image::RgbaImage {
    let longest = image.width().max(image.height());
    if longest <= side {
        return image.clone();
    }
    let factor = side as f64 / longest as f64;
    let (width, height) = (((image.width() as f64 * factor).round() as u32).max(1), ((image.height() as f64 * factor).round() as u32).max(1));
    image::imageops::resize(image, width, height, image::imageops::FilterType::Triangle)
}

/// The preview of images of these real sizes (with their small copies).
fn render_preview(images: &[((u32, u32), image::RgbaImage)], options: &CombineOptions, background: [u8; 4]) -> Result<(u32, u32, Vec<u8>), String> {
    let sizes: Vec<(u32, u32)> = images.iter().map(|(size, _)| *size).collect();
    let scale = fit_scale(&sizes, options);
    let scaled: Vec<(u32, u32)> = if scale < 1.0 {
        sizes.iter().map(|&(width, height)| (((width as f64 * scale).round() as u32).max(1), ((height as f64 * scale).round() as u32).max(1))).collect()
    } else {
        sizes
    };
    let placement = layout(&scaled, options);
    let factor = (PREVIEW_SIDE as f64 / placement.width.max(placement.height).max(1) as f64).min(1.0);
    let at = |value: u32| (value as f64 * factor).round() as u32;
    let mut canvas = image::RgbaImage::from_pixel(at(placement.width).max(1), at(placement.height).max(1), image::Rgba(background));
    for ((_, small), &(x, y, width, height)) in images.iter().zip(&placement.frames) {
        let fitted = image::imageops::resize(small, at(width).max(1), at(height).max(1), image::imageops::FilterType::Triangle);
        image::imageops::overlay(&mut canvas, &fitted, i64::from(at(x)), i64::from(at(y)));
    }
    Ok((placement.width, placement.height, super::encode_png(&canvas)?))
}

/// The capture itself: the background as its original, the images as
/// layers in the document.
fn build(core: &SharedCore, images: Vec<image::RgbaImage>, options: &CombineOptions, background: [u8; 4]) -> Result<String, String> {
    let sizes: Vec<(u32, u32)> = images.iter().map(|image| image.dimensions()).collect();
    let scale = fit_scale(&sizes, options);
    let images: Vec<image::RgbaImage> = if scale < 1.0 {
        images
            .into_iter()
            .map(|image| {
                let (width, height) = (((image.width() as f64 * scale).round() as u32).max(1), ((image.height() as f64 * scale).round() as u32).max(1));
                image::imageops::resize(&image, width, height, image::imageops::FilterType::Triangle)
            })
            .collect()
    } else {
        images
    };
    let sizes: Vec<(u32, u32)> = images.iter().map(|image| image.dimensions()).collect();
    let placement = layout(&sizes, options);
    let base = image::RgbaImage::from_pixel(placement.width.max(1), placement.height.max(1), image::Rgba(background));
    let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let mut document = Document::new(base.width(), base.height(), 1.0, &now);
    let mut layers = Vec::with_capacity(images.len());
    let mut flat = base.clone();
    for (index, (image, (x, y, width, height))) in images.iter().zip(&placement.frames).enumerate() {
        let id = format!("i{}", index + 1);
        let src = format!("layers/{id}.png");
        let mut fields = Map::new();
        fields.insert("x".into(), Value::from(*x));
        fields.insert("y".into(), Value::from(*y));
        fields.insert("width".into(), Value::from(*width));
        fields.insert("height".into(), Value::from(*height));
        fields.insert("src".into(), Value::from(src.clone()));
        document.items.push(Item { id, kind: "image".into(), fields });
        layers.push((src, super::encode_png(image)?));
        image::imageops::overlay(&mut flat, image, i64::from(*x), i64::from(*y));
    }
    let id = core.captures.create_combined(&super::encode_png(&base)?, &super::encode_png(&flat)?, &layers, &document)?;
    super::changed(core);
    Ok(id)
}

/// A part of a split: its rectangle in the export, in pixels, and its
/// row and column (from 1).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Part {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub row: u32,
    pub column: u32,
}

/// The parts the guides make: `xs` and `ys` are the inner guide lines (in
/// pixels of an image `width` x `height`), sorted, inside, without
/// repeats; rows first.
pub fn parts(width: u32, height: u32, xs: &[u32], ys: &[u32]) -> Vec<Part> {
    let edges = |lines: &[u32], size: u32| {
        let mut edges: Vec<u32> = lines.iter().copied().filter(|&line| line > 0 && line < size).collect();
        edges.sort_unstable();
        edges.dedup();
        edges.truncate(MAX_PARTS - 1);
        let mut all = vec![0];
        all.extend(edges);
        all.push(size);
        all
    };
    let (columns, rows) = (edges(xs, width), edges(ys, height));
    let mut parts = Vec::new();
    for (row, pair) in rows.windows(2).enumerate() {
        for (column, columns_pair) in columns.windows(2).enumerate() {
            parts.push(Part { x: columns_pair[0], y: pair[0], width: columns_pair[1] - columns_pair[0], height: pair[1] - pair[0], row: row as u32 + 1, column: column as u32 + 1 });
        }
    }
    parts
}

/// "Screenshot 2026-12-08 at 14.03.12 1-2.png".
pub fn part_name(stem: &str, part: &Part) -> String {
    format!("{stem} {}-{}.png", part.row, part.column)
}

/// The export cut into its parts, as PNGs with their names.
pub fn cut(png: &[u8], stem: &str, xs: &[u32], ys: &[u32]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let image = image::load_from_memory(png).map_err(|error| error.to_string())?.to_rgba8();
    let parts = parts(image.width(), image.height(), xs, ys);
    if parts.len() < 2 {
        return Err(t!("Add a guide to split the image."));
    }
    parts
        .iter()
        .map(|part| {
            let piece = image::imageops::crop_imm(&image, part.x, part.y, part.width, part.height).to_image();
            Ok((part_name(stem, part), super::encode_png(&piece)?))
        })
        .collect()
}

/// A name that isn't taken in `folder`: "name.png", else "name (2).png"...
pub fn free_name(folder: &Path, name: &str) -> PathBuf {
    let first = folder.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, "png"));
    (2..).map(|number| folder.join(format!("{stem} ({number}).{extension}"))).find(|path| !path.exists()).unwrap_or(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(layout: Layout, gap: u32, align: Align) -> CombineOptions {
        CombineOptions { layout, gap, background: "#FFFFFF".into(), align }
    }

    #[test]
    fn side_by_side_aligns_vertically_with_the_gap_around() {
        let sizes = [(100, 50), (40, 80)];
        let placed = layout(&sizes, &options(Layout::Horizontal, 10, Align::Center));
        assert_eq!((placed.width, placed.height), (170, 100));
        assert_eq!(placed.frames, vec![(10, 25, 100, 50), (120, 10, 40, 80)]);
        let bottom = layout(&sizes, &options(Layout::Horizontal, 0, Align::End));
        assert_eq!(bottom.frames, vec![(0, 30, 100, 50), (100, 0, 40, 80)]);
        let top = layout(&sizes, &options(Layout::Horizontal, 0, Align::Start));
        assert_eq!(top.frames, vec![(0, 0, 100, 50), (100, 0, 40, 80)]);
    }

    #[test]
    fn stacked_aligns_horizontally() {
        let placed = layout(&[(100, 50), (40, 80)], &options(Layout::Vertical, 4, Align::End));
        assert_eq!((placed.width, placed.height), (108, 142));
        assert_eq!(placed.frames, vec![(4, 4, 100, 50), (64, 58, 40, 80)]);
    }

    #[test]
    fn a_grid_is_as_square_as_it_gets() {
        assert_eq!([1, 2, 3, 4, 5, 9, 10, 20].map(grid_columns), [1, 2, 2, 2, 3, 3, 4, 5]);
        let placed = layout(&[(10, 10), (20, 10), (10, 30)], &options(Layout::Grid, 0, Align::Start));
        // Columns 20 wide (10, 10) and 20; rows 10 and 30 tall.
        assert_eq!((placed.width, placed.height), (30, 40));
        assert_eq!(placed.frames, vec![(0, 0, 10, 10), (10, 0, 20, 10), (0, 10, 10, 30)]);
        let centered = layout(&[(10, 10), (20, 10), (10, 30)], &options(Layout::Grid, 0, Align::Center));
        assert_eq!(centered.frames[0], (0, 0, 10, 10));
        assert_eq!(centered.frames[1], (10, 0, 20, 10));
    }

    #[test]
    fn huge_combinations_are_scaled_to_fit() {
        let sizes = [(10_000, 100), (10_000, 100)];
        let scale = fit_scale(&sizes, &options(Layout::Horizontal, 0, Align::Center));
        assert!((scale - 16_384.0 / 20_000.0).abs() < 1e-9);
        assert_eq!(fit_scale(&[(10, 10), (10, 10)], &options(Layout::Grid, 8, Align::Center)), 1.0);
    }

    #[test]
    fn colors() {
        assert_eq!(parse_color("#FF8000"), Some([255, 128, 0, 255]));
        assert_eq!(parse_color("FF8000"), None);
        assert_eq!(parse_color("#FFF"), None);
    }

    #[test]
    fn guides_make_parts_rows_first() {
        let parts = parts(100, 60, &[50], &[20, 40]);
        assert_eq!(parts.len(), 6);
        assert_eq!(parts[0], Part { x: 0, y: 0, width: 50, height: 20, row: 1, column: 1 });
        assert_eq!(parts[1], Part { x: 50, y: 0, width: 50, height: 20, row: 1, column: 2 });
        assert_eq!(parts[5], Part { x: 50, y: 40, width: 50, height: 20, row: 3, column: 2 });
        assert_eq!(part_name("Shot", &parts[5]), "Shot 3-2.png");
        // Lines on the edge, outside, or repeated don't make empty parts.
        assert_eq!(super::parts(100, 60, &[0, 100, 150, 30, 30], &[]).len(), 2);
        // At most 10 x 10.
        let many: Vec<u32> = (1..50).collect();
        assert_eq!(super::parts(100, 100, &many, &many).len(), 100);
    }

    #[test]
    fn cut_makes_pngs_of_the_parts() {
        let image = image::RgbaImage::from_fn(4, 2, |x, _| if x < 2 { image::Rgba([255, 0, 0, 255]) } else { image::Rgba([0, 0, 255, 255]) });
        let png = super::super::encode_png(&image).unwrap();
        let pieces = cut(&png, "A", &[2], &[]).unwrap();
        assert_eq!(pieces.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), vec!["A 1-1.png", "A 1-2.png"]);
        let right = image::load_from_memory(&pieces[1].1).unwrap().to_rgba8();
        assert_eq!(right.dimensions(), (2, 2));
        assert_eq!(right.get_pixel(0, 0).0, [0, 0, 255, 255]);
        assert!(cut(&png, "A", &[], &[]).is_err(), "one part isn't a split");
    }

    #[test]
    fn reads_images_without_an_extension() {
        let folder = std::env::temp_dir().join(format!("aktar-combine-{}", crate::util::new_id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("download");
        image::RgbaImage::from_pixel(3, 2, image::Rgba([1, 2, 3, 255])).save_with_format(&path, image::ImageFormat::Png).unwrap();
        assert_eq!(read_image(&path).unwrap().dimensions(), (3, 2));
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn free_names() {
        let folder = std::env::temp_dir().join(format!("aktar-split-{}", crate::util::new_id()));
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!(free_name(&folder, "A 1-1.png"), folder.join("A 1-1.png"));
        std::fs::write(folder.join("A 1-1.png"), b"x").unwrap();
        assert_eq!(free_name(&folder, "A 1-1.png"), folder.join("A 1-1 (2).png"));
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn previews_keep_the_real_size_and_stay_small() {
        let red = image::RgbaImage::from_pixel(100, 50, image::Rgba([255, 0, 0, 255]));
        let blue = image::RgbaImage::from_pixel(2000, 1000, image::Rgba([0, 0, 255, 255]));
        let options = CombineOptions { layout: Layout::Vertical, gap: 10, background: "#FFFFFF".into(), align: Align::Center };
        let images = vec![((100, 50), red), ((2000, 1000), shrink(&blue, PREVIEW_SIDE))];
        let (width, height, png) = render_preview(&images, &options, [255, 255, 255, 255]).unwrap();
        assert_eq!((width, height), (2020, 1080));
        let picture = image::load_from_memory(&png).unwrap();
        assert_eq!(picture.width(), PREVIEW_SIDE);
        assert!(picture.height() < PREVIEW_SIDE);
    }
}
