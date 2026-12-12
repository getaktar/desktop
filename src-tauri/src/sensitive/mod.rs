//! "Check for sensitive info before uploading" (the Mac repo's
//! docs/capture-editor.md, "Sensitive info", AKT-57). Before an upload goes
//! (`uploads::run`, ahead of the destination's Before Upload script),
//! Aktar looks for secrets and personal data on this PC:
//!
//! - images (up to 50 megapixels): the text the system's text recognition
//!   finds (`text_reader::read_lines`: Windows OCR, Tesseract on Linux),
//!   with each word's box;
//! - text files up to 1 MB (clipboard text goes up as one): the text;
//!   any file passing the text rule (`files::is_text`), whatever its name;
//! - PDFs, ZIP files and folders zipped on the way (`files`; the Mac repo's
//!   docs/checks-and-extras.md, part 1): Upload As Is or Cancel, and for a
//!   folder Leave Out These Files.
//!
//! The patterns are `patterns`. When something is found, an upload made by
//! hand waits for the prompt (`src/windows/SensitivePrompt.tsx`): for an
//! image Blur and Upload (pixelate items over the boxes, padded 4 px, in
//! the capture's document, so the capture folder keeps them), Review in
//! Editor, Upload As Is or Cancel; for text Mask and Upload, Upload As Is
//! or Cancel. Uploads nobody waits at (watched folders, the local API and
//! so the CLI) go on, and a notification says what was found. Looking never
//! takes longer than `TIME_LIMIT`: past that the upload goes on.

pub mod files;
pub mod patterns;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::captures::document::{Document, Item};
use crate::core::SharedCore;
use crate::t;
use crate::text_format::Word;
use crate::uploads::UploadInput;
use patterns::{Group, Kind, Match};

/// The longest the check holds an upload up.
pub const TIME_LIMIT: Duration = Duration::from_secs(3);
/// Text files bigger than this aren't read.
pub const MAX_TEXT_BYTES: u64 = 1_000_000;
/// Images bigger than this aren't read.
pub const MAX_PIXELS: u64 = 50_000_000;
/// Pixels added around each box that's blurred.
pub const PADDING: f64 = 4.0;
/// The pixelate item's block (`PIXEL_BLOCK` in src/lib/captureRender.ts).
pub const PIXEL_BLOCK: u32 = 12;

/// The block Blur and Upload uses for a box: its height (a found line
/// becomes one row of blocks, each about two characters wide, so nothing
/// stays readable), at least `PIXEL_BLOCK`.
pub fn redaction_block(height: u32) -> u32 {
    height.max(PIXEL_BLOCK)
}
pub const WINDOW_PREFIX: &str = "sensitive-";

/// One thing found in an image, in its pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Boxed {
    pub kind: Kind,
    pub excerpt: String,
    /// x, y, width, height.
    pub rect: [f64; 4],
}

/// What sort of file `Findings::File` is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileType {
    Pdf,
    Zip,
    /// A folder Aktar zips on the way: Leave Out These Files can make its
    /// ZIP without what was found.
    Folder,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Findings {
    Image { width: u32, height: u32, found: Vec<Boxed> },
    Text { text: String, matches: Vec<Match> },
    File { name: String, file_type: FileType, found: Vec<files::FileFinding> },
}

impl Findings {
    fn kinds(&self) -> Vec<Kind> {
        match self {
            Findings::Image { found, .. } => {
                // One secret may cover several boxes (lines): count it once.
                let mut seen: Vec<(Kind, &str)> = Vec::new();
                for item in found {
                    if !seen.contains(&(item.kind, item.excerpt.as_str())) {
                        seen.push((item.kind, item.excerpt.as_str()));
                    }
                }
                seen.into_iter().map(|(kind, _)| kind).collect()
            }
            Findings::Text { matches, .. } => matches.iter().map(|found| found.kind).collect(),
            Findings::File { found, .. } => found
                .iter()
                .flat_map(|finding| finding.kinds.iter())
                .filter_map(|kind| match kind {
                    files::FileKind::Pattern(kind) => Some(*kind),
                    files::FileKind::AuthorName => None,
                })
                .collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        match self {
            Findings::Image { found, .. } => found.is_empty(),
            Findings::Text { matches, .. } => matches.is_empty(),
            Findings::File { found, .. } => found.is_empty(),
        }
    }

    fn is_image(&self) -> bool {
        matches!(self, Findings::Image { .. })
    }
}

/// What's looked at in a file: an image, text, or nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Readable {
    Image,
    Text,
    Pdf,
    Zip,
    Folder,
}

/// The first bytes of a file, for the text rule.
fn sniff(path: &Path) -> Option<Vec<u8>> {
    let mut prefix = Vec::with_capacity(files::TEXT_SNIFF_BYTES);
    std::io::Read::read_to_end(&mut std::io::Read::take(std::fs::File::open(path).ok()?, files::TEXT_SNIFF_BYTES as u64), &mut prefix).ok()?;
    Some(prefix)
}

fn readable(path: &Path, filename: &str) -> Option<Readable> {
    let metadata = std::fs::metadata(path).ok()?;
    if metadata.is_dir() {
        return Some(Readable::Folder);
    }
    if !metadata.is_file() {
        return None;
    }
    let size = metadata.len();
    let lower = filename.to_ascii_lowercase();
    let content_type = crate::output::content_type(&lower);
    if content_type.starts_with("image/") && !content_type.contains("svg") {
        let (width, height) = image::image_dimensions(path).ok()?;
        return (u64::from(width) * u64::from(height) <= MAX_PIXELS).then_some(Readable::Image);
    }
    if content_type == "application/pdf" || lower.ends_with(".pdf") {
        return (size <= files::PDF_MAX_BYTES).then_some(Readable::Pdf);
    }
    if lower.ends_with(".zip") || content_type == "application/zip" {
        return (size <= files::ZIP_MAX_BYTES).then_some(Readable::Zip);
    }
    // Any file that passes the text rule, whatever its name.
    (size <= MAX_TEXT_BYTES && files::is_text(&sniff(path)?, size)).then_some(Readable::Text)
}

/// A word of the joined text: its line, its byte range and its box.
type Placed = (usize, usize, usize, [f64; 4]);

/// The lines read in an image as one text (lines joined with a newline),
/// with each word's place in it and its box.
fn joined(lines: &[Vec<Word>]) -> (String, Vec<Placed>) {
    let mut text = String::new();
    let mut words = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            text.push('\n');
        }
        let mut sorted: Vec<&Word> = line.iter().filter(|word| !word.text.trim().is_empty()).collect();
        sorted.sort_by(|a, b| a.left.total_cmp(&b.left));
        for (position, word) in sorted.iter().enumerate() {
            if position > 0 {
                text.push(' ');
            }
            let start = text.len();
            text.push_str(word.text.trim());
            words.push((index, start, text.len(), [word.left, word.top, word.width, word.height]));
        }
    }
    (text, words)
}

/// What's found in an image's lines: per match, one box per line it's on
/// (the words it touches).
pub fn image_findings(lines: &[Vec<Word>]) -> Vec<Boxed> {
    let (text, words) = joined(lines);
    let mut found = Vec::new();
    // A label's spaces joined; same length, so the offsets are the text's.
    for matched in patterns::find(&patterns::join_label_words(&text)) {
        let excerpt = patterns::mask_one(&text[matched.start..matched.end]);
        let mut by_line: Vec<(usize, [f64; 4])> = Vec::new();
        for &(line, start, end, rect) in &words {
            if end <= matched.start || start >= matched.end {
                continue;
            }
            match by_line.iter_mut().find(|(other, _)| *other == line) {
                Some((_, union)) => {
                    let right = (union[0] + union[2]).max(rect[0] + rect[2]);
                    let bottom = (union[1] + union[3]).max(rect[1] + rect[3]);
                    union[0] = union[0].min(rect[0]);
                    union[1] = union[1].min(rect[1]);
                    union[2] = right - union[0];
                    union[3] = bottom - union[1];
                }
                None => by_line.push((line, rect)),
            }
        }
        found.extend(by_line.into_iter().map(|(_, rect)| Boxed { kind: matched.kind, excerpt: excerpt.clone(), rect }));
    }
    found
}

/// Looks at the file. None when there's nothing it can read, or nothing
/// to read it with. Blocking (text recognition).
pub fn scan(path: &Path, filename: &str) -> Option<Findings> {
    match readable(path, filename)? {
        Readable::Text => {
            let text = files::read_text_file(path)?;
            let matches = patterns::find(&text);
            Some(Findings::Text { text, matches })
        }
        Readable::Pdf => Some(Findings::File { name: filename.to_string(), file_type: FileType::Pdf, found: files::scan_pdf_file(path)? }),
        Readable::Zip => Some(Findings::File { name: filename.to_string(), file_type: FileType::Zip, found: files::scan_zip_file(path)? }),
        Readable::Folder => Some(Findings::File { name: filename.to_string(), file_type: FileType::Folder, found: files::scan_folder(path)? }),
        Readable::Image => {
            let (width, height) = image::image_dimensions(path).ok()?;
            let lines = crate::text_reader::read_lines(path).ok()?;
            Some(Findings::Image { width, height, found: image_findings(&lines) })
        }
    }
}

/// `scan`, given at most `TIME_LIMIT`.
pub async fn scan_in_time(path: &Path, filename: &str) -> Option<Findings> {
    let (path, filename) = (path.to_path_buf(), filename.to_string());
    let scanning = tauri::async_runtime::spawn_blocking(move || scan(&path, &filename));
    match tokio::time::timeout(TIME_LIMIT, scanning).await {
        Ok(Ok(findings)) => findings,
        Ok(Err(_)) => None,
        Err(_) => {
            log::info!("The sensitive info check took too long; the upload goes on");
            None
        }
    }
}

fn group_count(group: Group, count: usize) -> String {
    let one = count == 1;
    match group {
        Group::ApiKey if one => t!("1 API key"),
        Group::ApiKey => t!("{0} API keys", count),
        Group::Token if one => t!("1 access token"),
        Group::Token => t!("{0} access tokens", count),
        Group::PrivateKey if one => t!("1 private key"),
        Group::PrivateKey => t!("{0} private keys", count),
        Group::Email if one => t!("1 email address"),
        Group::Email => t!("{0} email addresses", count),
        Group::Card if one => t!("1 card number"),
        Group::Card => t!("{0} card numbers", count),
        Group::Iban if one => t!("1 IBAN"),
        Group::Iban => t!("{0} IBANs", count),
        Group::Phone if one => t!("1 phone number"),
        Group::Phone => t!("{0} phone numbers", count),
        Group::AuthorName if one => t!("1 author name"),
        Group::AuthorName => t!("{0} author names", count),
    }
}

/// A found item's name in the prompt's list.
fn group_name(group: Group) -> String {
    match group {
        Group::ApiKey => t!("API key"),
        Group::Token => t!("Access token"),
        Group::PrivateKey => t!("Private key"),
        Group::Email => t!("Email address"),
        Group::Card => t!("Card number"),
        Group::Iban => t!("IBAN"),
        Group::Phone => t!("Phone number"),
        Group::AuthorName => t!("Author name"),
    }
}

/// "a, b and c".
fn join_list(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => {
            let head = rest.iter().skip(1).fold(rest[0].clone(), |list, part| t!("{0}, {1}", list, part));
            t!("{0} and {1}", head, last)
        }
    }
}

/// "2 API keys and 1 email address".
fn listed(kinds: &[Kind]) -> String {
    listed_groups(kinds.iter().map(|kind| kind.group()))
}

fn listed_groups(groups: impl IntoIterator<Item = Group>) -> String {
    let mut counts: std::collections::BTreeMap<Group, usize> = std::collections::BTreeMap::new();
    for group in groups {
        *counts.entry(group).or_default() += 1;
    }
    let parts: Vec<String> = counts.into_iter().map(|(group, count)| group_count(group, count)).collect();
    join_list(&parts)
}

/// At most 3 of `items` listed, then "and N more" in `more`'s words.
fn at_most_three(items: &[String], more: impl Fn(String, usize) -> String) -> String {
    if items.len() <= 3 {
        return join_list(items);
    }
    let head = items[1..3].iter().fold(items[0].clone(), |list, item| t!("{0}, {1}", list, item));
    more(head, items.len() - 3)
}

/// "build.zip has .env and 2 API keys in config/app.yml.", "report.pdf has
/// 1 API key on page 3." (sensitive-files-vectors.json, "summary").
fn file_sentence(name: &str, found: &[files::FileFinding]) -> String {
    use files::Place;
    let mut parts = Vec::new();
    // Secret entries by their last path component.
    let names: Vec<String> = found
        .iter()
        .filter(|finding| finding.by_name)
        .filter_map(|finding| match &finding.place {
            Place::Entry(entry) => Some(entry.rsplit('/').next().unwrap_or(entry).to_string()),
            _ => None,
        })
        .collect();
    if !names.is_empty() {
        parts.push(at_most_three(&names, |list, more| t!("{0} and {1} more files", list, more)));
    }
    // Text in entries.
    let entries: Vec<&files::FileFinding> = found.iter().filter(|finding| !finding.by_name && matches!(finding.place, Place::Entry(_))).collect();
    if !entries.is_empty() {
        let counts = listed_groups(entries.iter().flat_map(|finding| finding.kinds.iter().map(|kind| kind.group())));
        parts.push(match entries.as_slice() {
            [one] => match &one.place {
                Place::Entry(entry) => t!("{0} in {1}", counts, entry),
                _ => counts,
            },
            many => t!("{0} in {1} files", counts, many.len()),
        });
    }
    // Pages.
    let pages: Vec<&files::FileFinding> = found.iter().filter(|finding| matches!(finding.place, Place::Page(_))).collect();
    if !pages.is_empty() {
        let counts = listed_groups(pages.iter().flat_map(|finding| finding.kinds.iter().map(|kind| kind.group())));
        let numbers: Vec<String> = pages
            .iter()
            .filter_map(|finding| match finding.place {
                Place::Page(page) => Some(page.to_string()),
                _ => None,
            })
            .collect();
        parts.push(match numbers.as_slice() {
            [one] => t!("{0} on page {1}", counts, one),
            many => t!("{0} on pages {1}", counts, at_most_three(many, |list, more| t!("{0} and {1} more pages", list, more))),
        });
    }
    // The document info.
    let info: Vec<&files::FileFinding> = found.iter().filter(|finding| matches!(finding.place, Place::Metadata(_))).collect();
    if !info.is_empty() {
        let counts = listed_groups(info.iter().flat_map(|finding| finding.kinds.iter().map(|kind| kind.group())));
        parts.push(t!("{0} in the document info", counts));
    }
    t!("{0} has {1}.", name, join_list(&parts))
}

/// "This image shows 2 API keys and 1 email address."
pub fn sentence(findings: &Findings) -> String {
    if let Findings::File { name, found, .. } = findings {
        return file_sentence(name, found);
    }
    let list = listed(&findings.kinds());
    if findings.is_image() {
        t!("This image shows {0}.", list)
    } else {
        t!("This text has {0}.", list)
    }
}

// MARK: - Blurring and masking

/// `rect` grown by `PADDING` and cut to the image, as whole pixels.
fn padded(rect: [f64; 4], width: u32, height: u32) -> Option<(u32, u32, u32, u32)> {
    let left = (rect[0] - PADDING).floor().max(0.0);
    let top = (rect[1] - PADDING).floor().max(0.0);
    let right = (rect[0] + rect[2] + PADDING).ceil().min(f64::from(width));
    let bottom = (rect[1] + rect[3] + PADDING).ceil().min(f64::from(height));
    (right > left && bottom > top).then_some((left as u32, top as u32, (right - left) as u32, (bottom - top) as u32))
}

/// Pixelate as the editor's export does it (src/lib/captureRender.ts):
/// each block's pixels become their average (rounded half up), blocks
/// counted from the box's top left.
pub fn pixelate(image: &mut image::RgbaImage, (x, y, width, height): (u32, u32, u32, u32), block: u32) {
    let block = block.max(1);
    let right = (x + width).min(image.width());
    let bottom = (y + height).min(image.height());
    let mut top = y;
    while top < bottom {
        let mut left = x;
        let block_bottom = (top + block).min(bottom);
        while left < right {
            let block_right = (left + block).min(right);
            let count = u64::from((block_bottom - top) * (block_right - left));
            let mut sums = [0u64; 4];
            for row in top..block_bottom {
                for column in left..block_right {
                    for (sum, value) in sums.iter_mut().zip(image.get_pixel(column, row).0) {
                        *sum += u64::from(value);
                    }
                }
            }
            let average = sums.map(|sum| ((2 * sum + count) / (2 * count)) as u8);
            for row in top..block_bottom {
                for column in left..block_right {
                    image.put_pixel(column, row, image::Rgba(average));
                }
            }
            left = block_right;
        }
        top = block_bottom;
    }
}

fn next_id(document: &Document, letter: &str) -> String {
    (1..).map(|number| format!("{letter}{number}")).find(|id| document.items.iter().all(|item| &item.id != id)).unwrap_or_default()
}

/// Adds a pixelate item per box (export pixels) to the document, in image
/// pixels under its crop, and pixelates the export to match. The boxes are
/// cut to the content (the crop) first, so the item and the export agree.
pub fn add_pixelate_items(document: &mut Document, export: &mut image::RgbaImage, boxes: &[(u32, u32, u32, u32)]) {
    let canvas = document.canvas();
    let (content_width, content_height) = document.content_size();
    let (crop_x, crop_y) = document.crop.as_ref().map_or((0.0, 0.0), |crop| (crop.x, crop.y));
    for &(x, y, width, height) in boxes {
        let left = i64::from(x).max(canvas.content_x);
        let top = i64::from(y).max(canvas.content_y);
        let right = (i64::from(x) + i64::from(width)).min(canvas.content_x + content_width);
        let bottom = (i64::from(y) + i64::from(height)).min(canvas.content_y + content_height);
        if right <= left || bottom <= top {
            continue;
        }
        let mut fields = serde_json::Map::new();
        fields.insert("x".into(), Value::from((left - canvas.content_x) as f64 + crop_x));
        fields.insert("y".into(), Value::from((top - canvas.content_y) as f64 + crop_y));
        fields.insert("width".into(), Value::from(right - left));
        fields.insert("height".into(), Value::from(bottom - top));
        let block = redaction_block((bottom - top) as u32);
        fields.insert("block".into(), Value::from(block));
        let id = next_id(document, "x");
        document.items.push(Item { id, kind: "pixelate".into(), fields });
        pixelate(export, (left as u32, top as u32, (right - left) as u32, (bottom - top) as u32), block);
    }
}

/// What Blur and Upload (and Review in Editor) made: the capture with the
/// items, and the image to upload.
pub struct Blurred {
    pub capture_id: String,
    pub path: PathBuf,
    pub filename: String,
}

fn now_iso() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// Blurs the found boxes into a capture: the upload's own capture when it
/// came from one (and is its current image), else a new capture of the
/// image. Returns the capture and a copy of its new image to upload, a
/// JPEG when the file was one.
pub fn blur(core: &SharedCore, input: &UploadInput, path: &Path, filename: &str, boxes: &[[f64; 4]]) -> Result<Blurred, String> {
    let export = image::open(path).map_err(|error| error.to_string())?.to_rgba8();
    let pixel_boxes: Vec<_> = boxes.iter().filter_map(|rect| padded(*rect, export.width(), export.height())).collect();
    let own = input.capture_id.clone().filter(|id| {
        let document = core.captures.document(id);
        let size = core.captures.current_image(id).and_then(|current| image::image_dimensions(current).ok());
        let canvas = document.as_ref().map(Document::canvas);
        document.as_ref().is_none_or(|document| !document.is_read_only())
            && match canvas {
                Some(canvas) => size == Some((canvas.width as u32, canvas.height as u32)) && size == Some((export.width(), export.height())),
                None => size == Some((export.width(), export.height())),
            }
    });
    let (capture_id, mut document) = match own {
        Some(id) => {
            let document = core.captures.document(&id).unwrap_or_else(|| Document::new(export.width(), export.height(), 1.0, &now_iso()));
            (id, document)
        }
        None => {
            let png = crate::captures::encode_png(&export)?;
            let id = core.captures.create(&png).map_err(|error| error.to_string())?;
            (id, Document::new(export.width(), export.height(), 1.0, &now_iso()))
        }
    };
    let mut blurred = export;
    add_pixelate_items(&mut document, &mut blurred, &pixel_boxes);
    document.updated_at = now_iso();
    let png = crate::captures::encode_png(&blurred)?;
    core.captures.save_edit(&capture_id, &document, &png)?;
    crate::captures::changed(core);
    // The copy that goes up: a JPEG stays one; anything else is the PNG.
    let lower = filename.to_ascii_lowercase();
    let jpeg = lower.ends_with(".jpg") || lower.ends_with(".jpeg");
    let png_name = if lower.ends_with(".png") || jpeg { filename.to_string() } else { format!("{}.png", crate::util::split_extension(filename).0) };
    let (copy, _) = crate::clipboard::new_capture_file(if jpeg { "jpg" } else { "png" }).ok_or_else(|| t!("The upload could not be queued."))?;
    let current = core.captures.current_image(&capture_id).ok_or_else(|| t!("This capture is no longer on this PC."))?;
    crate::captures::write_as(&current, &copy)?;
    Ok(Blurred { capture_id, path: copy, filename: if jpeg { filename.to_string() } else { png_name } })
}

/// Mask and Upload: a copy of the text with each match masked.
pub fn mask(text: &str, matches: &[Match], filename: &str) -> Result<PathBuf, String> {
    let extension = crate::util::split_extension(filename).1;
    let (copy, _) = crate::clipboard::new_capture_file(if extension.is_empty() { "txt" } else { extension }).ok_or_else(|| t!("The upload could not be queued."))?;
    std::fs::write(&copy, patterns::mask(text, matches)).map_err(|error| error.to_string())?;
    Ok(copy)
}

// MARK: - The prompt

/// What the prompt's buttons answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// Blurs every found item but these (indexes into `Request::items`,
    /// whose Blur box the user unticked).
    Blur(Vec<usize>),
    Review,
    Mask,
    AsIs,
    Cancel,
    LeaveOut,
}

impl Choice {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "blur" => Some(Choice::Blur(Vec::new())),
            other if other.starts_with("blur:") => Some(Choice::Blur(other["blur:".len()..].split(',').filter_map(|index| index.trim().parse().ok()).collect())),
            "review" => Some(Choice::Review),
            "mask" => Some(Choice::Mask),
            "asIs" => Some(Choice::AsIs),
            "cancel" => Some(Choice::Cancel),
            "leaveOut" => Some(Choice::LeaveOut),
            _ => None,
        }
    }
}

/// One found item, as the prompt lists it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundItem {
    pub label: String,
    /// Its first 4 characters, the rest as bullets.
    pub excerpt: String,
    /// Its boxes in an image (indexes into `Request::boxes`), numbered on
    /// the preview.
    pub boxes: Vec<usize>,
}

/// What the prompt shows.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub filename: String,
    pub message: String,
    pub image: bool,
    /// A PDF, ZIP or folder: no Blur or Mask.
    pub file: bool,
    /// A folder Aktar zips: Leave Out These Files.
    pub leave_out: bool,
    pub items: Vec<FoundItem>,
    /// The boxes, as fractions of the image (x, y, width, height).
    pub boxes: Vec<[f64; 4]>,
}

struct Pending {
    request: Request,
    preview: Option<Vec<u8>>,
    answer: tokio::sync::oneshot::Sender<Choice>,
}

static PENDING: Mutex<Option<HashMap<String, Pending>>> = Mutex::new(None);

/// For each found box of an image, the index of the item the prompt lists
/// it under (one secret may cover several boxes; the same one twice is
/// listed once).
fn image_items(found: &[Boxed]) -> (Vec<FoundItem>, Vec<usize>) {
    let mut items: Vec<FoundItem> = Vec::new();
    let mut of_box = Vec::new();
    for item in found {
        let listed = FoundItem { label: group_name(item.kind.group()), excerpt: item.excerpt.clone(), boxes: Vec::new() };
        let index = match items.iter().position(|other| other.label == listed.label && other.excerpt == listed.excerpt) {
            Some(index) => index,
            None => {
                items.push(listed);
                items.len() - 1
            }
        };
        items[index].boxes.push(of_box.len());
        of_box.push(index);
    }
    (items, of_box)
}

fn request_for(findings: &Findings, filename: &str) -> Request {
    let mut items: Vec<FoundItem> = Vec::new();
    let mut boxes = Vec::new();
    match findings {
        Findings::Image { width, height, found } => {
            let (width, height) = (f64::from((*width).max(1)), f64::from((*height).max(1)));
            items = image_items(found).0;
            for item in found {
                boxes.push([item.rect[0] / width, item.rect[1] / height, item.rect[2] / width, item.rect[3] / height]);
            }
        }
        Findings::Text { text, matches } => {
            for found in matches {
                items.push(FoundItem { label: group_name(found.kind.group()), excerpt: patterns::mask_one(&text[found.start..found.end]), boxes: Vec::new() });
            }
        }
        Findings::File { found, .. } => {
            for finding in found {
                let place = match &finding.place {
                    files::Place::Entry(entry) => entry.clone(),
                    files::Place::Page(page) => t!("Page {0}", page),
                    files::Place::Metadata(_) => t!("Document info"),
                };
                if finding.by_name {
                    items.push(FoundItem { label: t!("Secret file"), excerpt: place, boxes: Vec::new() });
                    continue;
                }
                for (index, kind) in finding.kinds.iter().enumerate() {
                    let detail = finding.value.clone().or_else(|| finding.excerpts.get(index).cloned()).unwrap_or_default();
                    items.push(FoundItem { label: format!("{} ({place})", group_name(kind.group())), excerpt: detail, boxes: Vec::new() });
                }
            }
        }
    }
    let leave_out = matches!(findings, Findings::File { file_type: FileType::Folder, .. });
    Request { filename: filename.to_string(), message: sentence(findings), image: findings.is_image(), file: matches!(findings, Findings::File { .. }), leave_out, items, boxes }
}

/// A small PNG of the image for the prompt.
fn preview(path: &Path) -> Option<Vec<u8>> {
    let image = image::open(path).ok()?;
    let small = if image.width() > 560 || image.height() > 360 { image.thumbnail(560, 360) } else { image };
    crate::captures::encode_png(&small.to_rgba8()).ok()
}

pub fn request(id: &str) -> Option<Request> {
    PENDING.lock().unwrap().as_ref()?.get(id).map(|pending| pending.request.clone())
}

pub fn preview_png(id: &str) -> Option<Vec<u8>> {
    PENDING.lock().unwrap().as_ref()?.get(id).and_then(|pending| pending.preview.clone())
}

pub fn resolve(app: &AppHandle, id: &str, choice: &str) {
    let pending = PENDING.lock().unwrap().as_mut().and_then(|pending| pending.remove(id));
    if let Some(pending) = pending {
        let _ = pending.answer.send(Choice::parse(choice).unwrap_or(Choice::Cancel));
    }
    if let Some(window) = app.get_webview_window(&format!("{WINDOW_PREFIX}{id}")) {
        let _ = window.destroy();
    }
}

/// Shows the prompt and waits for its answer; closing it is Cancel.
async fn ask(core: &SharedCore, request: Request, preview: Option<Vec<u8>>) -> Choice {
    let id = crate::util::new_id();
    let (sender, mut receiver) = tokio::sync::oneshot::channel();
    let image = request.image;
    PENDING.lock().unwrap().get_or_insert_with(HashMap::new).insert(id.clone(), Pending { request, preview, answer: sender });
    let label = format!("{WINDOW_PREFIX}{id}");
    crate::panel::hide(&core.app);
    let built = WebviewWindowBuilder::new(&core.app, &label, WebviewUrl::App(format!("index.html#/sensitive?id={id}").into()))
        .title(format!("{} - Aktar", t!("Sensitive Info")))
        .background_color(crate::windows::background_color())
        .inner_size(540.0, if image { 600.0 } else { 440.0 })
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .always_on_top(true)
        .center()
        .build();
    match built {
        Ok(window) => {
            let _ = window.set_focus();
        }
        Err(error) => {
            // Nobody can be asked: as with automatic uploads.
            log::error!("Could not show the sensitive info prompt: {error}");
            PENDING.lock().unwrap().as_mut().and_then(|pending| pending.remove(&id));
            return Choice::AsIs;
        }
    }
    loop {
        tokio::select! {
            answer = &mut receiver => return answer.unwrap_or(Choice::Cancel),
            () = tokio::time::sleep(Duration::from_millis(400)) => {
                if core.app.get_webview_window(&label).is_none() {
                    PENDING.lock().unwrap().as_mut().and_then(|pending| pending.remove(&id));
                    return receiver.try_recv().unwrap_or(Choice::Cancel);
                }
            }
        }
    }
}

#[tauri::command]
pub fn sensitive_request(id: String) -> Option<Request> {
    request(&id)
}

#[tauri::command]
pub fn sensitive_preview(id: String) -> Result<tauri::ipc::Response, String> {
    preview_png(&id).map(tauri::ipc::Response::new).ok_or_else(|| "No preview".to_string())
}

/// `blur`, `review`, `mask`, `asIs` or `cancel`.
#[tauri::command]
pub fn sensitive_resolve(app: AppHandle, id: String, choice: String) {
    resolve(&app, &id, &choice);
}

// MARK: - Before an upload

/// What the upload does after the check.
pub enum Verdict {
    /// Goes on with the file as it is.
    Go,
    /// Goes on with another file (blurred or masked), maybe a new capture.
    Replaced { path: PathBuf, filename: String, capture_id: Option<String> },
    /// Stops here (Cancel, or Review in Editor, which opened the editor).
    Stop,
    /// A folder's ZIP without these files (paths inside the folder).
    LeaveOut(Vec<String>),
}

/// The check for one upload, when the setting is on. `automatic`: nobody
/// is there to ask (a watched folder, the local API).
pub async fn check(core: &SharedCore, input: &UploadInput, path: &Path, filename: &str, automatic: bool) -> Verdict {
    if !core.settings.get().check_sensitive_info {
        return Verdict::Go;
    }
    let Some(findings) = scan_in_time(path, filename).await.filter(|findings| !findings.is_empty()) else { return Verdict::Go };
    if automatic {
        crate::uploads::show_notification(core, &t!("Sensitive info in {0}", filename), &t!("{0} It was uploaded anyway, since nobody was asked.", sentence(&findings)));
        return Verdict::Go;
    }
    let preview = match &findings {
        Findings::Image { .. } => {
            let path = path.to_path_buf();
            tauri::async_runtime::spawn_blocking(move || preview(&path)).await.ok().flatten()
        }
        Findings::Text { .. } | Findings::File { .. } => None,
    };
    let choice = ask(core, request_for(&findings, filename), preview).await;
    match (&choice, &findings) {
        (Choice::AsIs, _) => Verdict::Go,
        (Choice::Cancel, _) => Verdict::Stop,
        (Choice::Blur(_) | Choice::Review, Findings::Image { found, .. }) => {
            let skipped: &[usize] = if let Choice::Blur(skipped) = &choice { skipped } else { &[] };
            let of_box = image_items(found).1;
            let boxes: Vec<[f64; 4]> = found.iter().zip(&of_box).filter(|(_, item)| !skipped.contains(item)).map(|(item, _)| item.rect).collect();
            if boxes.is_empty() {
                return Verdict::Go;
            }
            let (core_for_blur, input, path, filename_owned) = (core.clone(), input.clone(), path.to_path_buf(), filename.to_string());
            let blurred = tauri::async_runtime::spawn_blocking(move || blur(&core_for_blur, &input, &path, &filename_owned, &boxes)).await.map_err(|error| error.to_string()).and_then(|result| result);
            match blurred {
                Ok(blurred) if choice == Choice::Review => {
                    let _ = std::fs::remove_file(&blurred.path);
                    crate::captures::ui::open_editor(&core.app, &blurred.capture_id, None);
                    Verdict::Stop
                }
                Ok(blurred) => Verdict::Replaced { path: blurred.path, filename: blurred.filename, capture_id: Some(blurred.capture_id) },
                Err(error) => {
                    // Nothing leaves without the blur the user asked for.
                    crate::uploads::show_notification(core, &t!("Upload failed"), &t!("The image couldn’t be blurred: {0}", error));
                    Verdict::Stop
                }
            }
        }
        (Choice::Mask, Findings::Text { text, matches }) => match mask(text, matches, filename) {
            Ok(path) => Verdict::Replaced { path, filename: filename.to_string(), capture_id: input.capture_id.clone() },
            Err(error) => {
                crate::uploads::show_notification(core, &t!("Upload failed"), &error);
                Verdict::Stop
            }
        },
        (Choice::LeaveOut, Findings::File { file_type: FileType::Folder, found, .. }) => Verdict::LeaveOut(files::left_out(found, &crate::folder_upload::name(path))),
        // A button that doesn't go with the kind (never shown): stop.
        _ => Verdict::Stop,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_blur_with_unticked_items() {
        assert_eq!(Choice::parse("blur"), Some(Choice::Blur(Vec::new())));
        assert_eq!(Choice::parse("blur:1,3"), Some(Choice::Blur(vec![1, 3])));
        assert_eq!(Choice::parse("blur:"), Some(Choice::Blur(Vec::new())));
        assert_eq!(Choice::parse("asIs"), Some(Choice::AsIs));
        assert_eq!(Choice::parse("nope"), None);
    }

    fn word(text: &str, left: f64, top: f64, width: f64) -> Word {
        Word { text: text.into(), left, top, width, height: 20.0 }
    }

    #[test]
    fn finds_boxes_for_the_words_a_match_covers() {
        let aws = format!("{}{}", "AKIA", "QWERTYUIOPASDFGH");
        let lines = vec![
            vec![word("key:", 10.0, 10.0, 40.0), word(&aws, 60.0, 10.0, 200.0)],
            vec![word("mail", 10.0, 40.0, 40.0), word("me@example.com", 60.0, 40.0, 150.0), word("please", 220.0, 40.0, 60.0)],
        ];
        let found = image_findings(&lines);
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].kind, found[0].rect), (Kind::AwsAccessKey, [60.0, 10.0, 200.0, 20.0]));
        assert_eq!((found[1].kind, found[1].rect), (Kind::Email, [60.0, 40.0, 150.0, 20.0]));
        assert_eq!(found[1].excerpt, "me@e••••••••••");
        let findings = Findings::Image { width: 300, height: 80, found };
        assert_eq!(listed(&findings.kinds()), "1 API key and 1 email address");
        assert_eq!(sentence(&findings), "This image shows 1 API key and 1 email address.");
    }

    #[test]
    fn a_label_read_with_spaces_is_joined() {
        // Windows OCR reads AWS_SECRET_ACCESS_KEY=... as these words.
        let value = format!("KEY:{}", "wJalrXUtnFEMI/K7MDENG");
        let lines = vec![vec![word("AWS", 0.0, 0.0, 40.0), word("SECRET", 50.0, 0.0, 80.0), word("ACCESS", 140.0, 0.0, 80.0), word(&value, 230.0, 0.0, 300.0)]];
        let found = image_findings(&lines);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].kind, found[0].rect), (Kind::LabelledSecret, [230.0, 0.0, 300.0, 20.0]));
    }

    #[test]
    fn a_private_key_over_several_lines_has_a_box_per_line() {
        let begin = format!("-----BEGIN RSA {}-----", "PRIVATE KEY");
        let lines = vec![vec![word(&begin, 0.0, 0.0, 300.0)], vec![word("MIIEow", 0.0, 30.0, 80.0)]];
        let found = image_findings(&lines);
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|item| item.kind == Kind::PrivateKey));
        let findings = Findings::Image { width: 300, height: 60, found };
        assert_eq!(listed(&findings.kinds()), "1 private key");
    }

    #[test]
    fn lists_counts() {
        let kinds = [Kind::ApiKey, Kind::GithubToken, Kind::Email, Kind::Phone];
        assert_eq!(listed(&kinds), "2 API keys, 1 email address and 1 phone number");
        let text = Findings::Text { text: String::new(), matches: vec![Match { kind: Kind::ApiKey, start: 0, end: 0 }] };
        assert_eq!(sentence(&text), "This text has 1 API key.");
    }

    #[test]
    fn file_sentences_match_the_vectors() {
        let vectors: Value = serde_json::from_str(include_str!("../../../docs/sensitive-files-vectors.json")).unwrap();
        let docs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs");
        for fixture in vectors["fixtures"].as_array().unwrap() {
            let Some(english) = fixture.get("summaryEnglish").and_then(Value::as_str) else { continue };
            let file = fixture["file"].as_str().unwrap();
            let name = file.rsplit('/').next().unwrap();
            let findings = scan(&docs.join(file), name).unwrap();
            assert_eq!(sentence(&findings), format!("{english}."), "{file}");
        }
        use files::{FileFinding, FileKind, Place};
        let page = |page: u32| FileFinding { place: Place::Page(page), by_name: false, kinds: vec![FileKind::Pattern(Kind::Email)], value: None, excerpts: vec![] };
        let many = Findings::File { name: "r.pdf".into(), file_type: FileType::Pdf, found: (1..=5).map(page).collect() };
        assert_eq!(sentence(&many), "r.pdf has 5 email addresses on pages 1, 2, 3 and 2 more pages.");
        let author = FileFinding { place: Place::Metadata("Author".into()), by_name: false, kinds: vec![FileKind::AuthorName], value: Some("Jane".into()), excerpts: vec![] };
        let mixed = Findings::File { name: "r.pdf".into(), file_type: FileType::Pdf, found: vec![page(2), page(4), author] };
        assert_eq!(sentence(&mixed), "r.pdf has 2 email addresses on pages 2 and 4 and 1 author name in the document info.");
        let names = |count: usize| Findings::File {
            name: "b.zip".into(),
            file_type: FileType::Zip,
            found: (0..count).map(|index| FileFinding { place: Place::Entry(format!("d/{index}.pem")), by_name: true, kinds: vec![], value: None, excerpts: vec![] }).collect(),
        };
        assert_eq!(sentence(&names(5)), "b.zip has 0.pem, 1.pem, 2.pem and 2 more files.");
        let request = request_for(&names(1), "b.zip");
        assert!(request.file && !request.leave_out && !request.image);
    }

    #[test]
    fn pixelates_like_the_editor() {
        let mut image = image::RgbaImage::from_fn(30, 20, |x, y| image::Rgba([(x * 8) as u8, (y * 10) as u8, 7, 255]));
        pixelate(&mut image, (2, 3, 14, 12), PIXEL_BLOCK);
        // The first block is 12 x 12 from (2, 3): x 2..14 averages 60, y 3..15 averages 85.
        assert_eq!(image.get_pixel(2, 3).0, [60, 85, 7, 255]);
        assert_eq!(image.get_pixel(13, 14).0, [60, 85, 7, 255]);
        // The next one is 2 wide: x 14, 15 -> 116.
        assert_eq!(image.get_pixel(15, 3).0, [116, 85, 7, 255]);
        // Outside the box nothing changed.
        assert_eq!(image.get_pixel(1, 3).0, [8, 30, 7, 255]);
        assert_eq!(image.get_pixel(16, 3).0, [128, 30, 7, 255]);
    }

    #[test]
    fn pads_and_cuts_boxes() {
        assert_eq!(padded([10.0, 10.0, 20.0, 5.5], 100, 100), Some((6, 6, 28, 14)));
        assert_eq!(padded([1.0, 95.0, 20.0, 10.0], 100, 100), Some((0, 91, 25, 9)));
        assert_eq!(padded([200.0, 0.0, 5.0, 5.0], 100, 100), None);
    }

    #[test]
    fn pixelate_items_land_under_the_crop_and_backdrop() {
        let mut document = Document::new(200, 100, 1.0, "2026-12-08T10:00:00Z");
        document.crop = Some(crate::captures::document::Rect { x: 50.0, y: 20.0, width: 100.0, height: 60.0, extra: Default::default() });
        document.backdrop = Some(serde_json::from_value(serde_json::json!({
            "kind": "solid", "colors": ["#ffffff"], "angle": 0, "padding": 10, "cornerRadius": 0, "shadow": false, "aspect": "auto"
        })).unwrap());
        let canvas = document.canvas();
        assert_eq!((canvas.width, canvas.height, canvas.content_x, canvas.content_y), (120, 80, 10, 10));
        let mut export = image::RgbaImage::new(120, 80);
        // A box partly over the padding: cut to the content.
        add_pixelate_items(&mut document, &mut export, &[(5, 15, 30, 10), (0, 0, 5, 5)]);
        assert_eq!(document.items.len(), 1);
        let item = &document.items[0];
        assert_eq!((item.id.as_str(), item.kind.as_str()), ("x1", "pixelate"));
        let get = |key: &str| item.fields[key].as_f64().unwrap();
        assert_eq!((get("x"), get("y"), get("width"), get("height")), (50.0, 25.0, 25.0, 10.0));
        // Shorter than 12: the editor's block.
        assert_eq!(get("block"), 12.0);
        assert_eq!(redaction_block(30), 30);
    }

    #[test]
    fn reads_text_files_and_masks_them() {
        let folder = std::env::temp_dir().join(format!("aktar-sensitive-{}", crate::util::new_id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("notes.txt");
        let key = format!("{}{}", "sk-", "proj-AbCdEfGhIjKlMnOpQrStUv0123");
        std::fs::write(&path, format!("OPENAI={key}\n")).unwrap();
        let Some(Findings::Text { text, matches }) = scan(&path, "notes.txt") else { panic!("not read") };
        assert_eq!(matches.len(), 1);
        let masked = mask(&text, &matches, "notes.txt").unwrap();
        assert!(std::fs::read_to_string(&masked).unwrap().starts_with("OPENAI=sk-p•"));
        let _ = std::fs::remove_file(masked);
        // Too big, or not text.
        std::fs::write(folder.join("big.txt"), vec![b'a'; MAX_TEXT_BYTES as usize + 1]).unwrap();
        assert!(scan(&folder.join("big.txt"), "big.txt").is_none());
        std::fs::write(folder.join("data.bin"), b"AKIA\0\x01").unwrap();
        assert!(scan(&folder.join("data.bin"), "data.bin").is_none());
        // Text whatever its name (docs/checks-and-extras.md, part 1).
        std::fs::write(folder.join("settings.whatever"), format!("password: {}", "hunter2hunter2")).unwrap();
        let Some(Findings::Text { matches, .. }) = scan(&folder.join("settings.whatever"), "settings.whatever") else { panic!("not read as text") };
        assert_eq!(matches.len(), 1);
        let _ = std::fs::remove_dir_all(folder);
    }
}
