//! Copy Text from Screen (the Mac app's docs/text-from-screen.md): the
//! system's screenshot tool takes an area, its text is read on this PC, and
//! goes on the clipboard. Nothing is uploaded. Windows reads with its own
//! OCR (Windows.Media.Ocr, in the languages installed for the user); Linux
//! with Tesseract when it's installed.
//!
//! The Library's text index (`library::text_index`) reads uploaded images
//! with the same engines (`read_in_background`, `engine_label`).

use std::path::Path;

use crate::core::SharedCore;
use crate::t;

/// What reading the image came to.
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
pub(crate) enum Reading {
    Text(String),
    /// Markdown or JSON, with the number of lines read.
    Formatted { text: String, lines: usize },
    Nothing,
    /// The reader itself isn't there (Tesseract on Linux, an OCR language
    /// on Windows), with what to do about it.
    Unavailable(String),
    /// The engine can't take this file (a format it can't decode).
    Unreadable,
}

/// Starts it from the tray, the panel or its shortcut.
pub fn start(core: &SharedCore) {
    let core = core.clone();
    tauri::async_runtime::spawn(async move {
        let Some((input, snapshot)) = crate::capture::screenshot_for_reading(&core).await else { return };
        let path = input.path.clone();
        let format = core.settings.get().text_format;
        let (reading, formats) = tauri::async_runtime::spawn_blocking(move || {
            let reading = read_as(&path, format);
            let formats = matches!(reading, Reading::Text(_) | Reading::Formatted { .. }).then(|| other_formats(&path, format, &reading));
            (reading, formats)
        })
        .await
        .unwrap_or((Reading::Nothing, None));
        if input.temporary {
            let _ = std::fs::remove_file(&input.path);
        }
        let (text, lines) = match reading {
            Reading::Text(text) => {
                let lines = text.lines().count();
                (text, lines)
            }
            Reading::Formatted { text, lines } => (text, lines),
            other => {
                // The snipping bar put the snip on the clipboard; what was
                // there before goes back (when the card closes).
                let hint = match other {
                    Reading::Unavailable(message) => message,
                    _ => t!("Select an area with the text in it, then try again."),
                };
                crate::screen_read::show(&core, crate::screen_read::Result::Nothing { title: t!("No text found"), hint }, snapshot);
                return;
            }
        };
        crate::clipboard::copy(&text);
        // The card says how many lines (never the text in a notification:
        // it may hold a secret and would stay in the notification center).
        let mut formats = formats.unwrap_or_default();
        match format {
            crate::text_format::TextFormat::Plain => formats.plain = Some(text),
            crate::text_format::TextFormat::Markdown => formats.markdown = Some(text),
            crate::text_format::TextFormat::Json => formats.json = Some(text),
        }
        crate::screen_read::show(&core, crate::screen_read::Result::Text { lines, format, formats }, snapshot);
    });
}

/// The card's other formats: Markdown and JSON from each word's place, and
/// plain text from the same rows when the setting isn't plain. A format
/// that can't be made stays None.
fn other_formats(path: &Path, chosen: crate::text_format::TextFormat, reading: &Reading) -> crate::screen_read::Formats {
    use crate::text_format::TextFormat;
    let rows = match reading {
        Reading::Formatted { .. } | Reading::Text(_) => read_pieces(path).ok().map(|pieces| crate::text_format::rows(&pieces)).filter(|rows| !rows.is_empty()),
        _ => None,
    };
    let make = |format: TextFormat| (format != chosen).then(|| rows.as_ref().map(|rows| crate::text_format::format(rows, format))).flatten();
    crate::screen_read::Formats { plain: make(TextFormat::Plain), markdown: make(TextFormat::Markdown), json: make(TextFormat::Json) }
}

/// Reads for Copy Text from Screen in the chosen format. Plain text is read
/// as before; Markdown and JSON need each word's place (`text_format`).
fn read_as(path: &Path, format: crate::text_format::TextFormat) -> Reading {
    if format == crate::text_format::TextFormat::Plain {
        return read(path, false);
    }
    match read_pieces(path) {
        Ok(pieces) => {
            let rows = crate::text_format::rows(&pieces);
            if rows.is_empty() {
                Reading::Nothing
            } else {
                Reading::Formatted { text: crate::text_format::format(&rows, format), lines: rows.len() }
            }
        }
        Err(reading) => reading,
    }
}

/// The local API's text recognition (`POST /v1/text-recognition`): the
/// rows of what the engine read, each one's cells left to right, boxes in
/// fractions of the image. Nothing read is no rows.
pub(crate) fn read_rows(path: &Path) -> Result<Vec<Vec<crate::text_format::Piece>>, Reading> {
    match read_pieces(path) {
        Ok(pieces) => Ok(crate::text_format::rows(&pieces)),
        Err(Reading::Nothing) => Ok(Vec::new()),
        Err(reading) => Err(reading),
    }
}

/// Lines with their spaces trimmed and empty ones dropped.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
fn tidy(text: &str) -> String {
    text.lines().map(str::trim_end).filter(|line| !line.trim().is_empty()).collect::<Vec<_>>().join("\n")
}

/// Reads an uploaded image for the text index, at low priority.
pub(crate) fn read_in_background(path: &Path) -> Reading {
    read(path, true)
}

/// What the index records as the engine that read an image, with its
/// languages ("winocr:en-US,tr", "tesseract:eng+tur"); None when there's
/// no reader on this PC. A change of languages re-reads images where
/// nothing was found.
#[cfg(windows)]
pub(crate) fn engine_label() -> Option<String> {
    use windows::Media::Ocr::OcrEngine;
    OcrEngine::TryCreateFromUserProfileLanguages().ok()?;
    let languages = OcrEngine::AvailableRecognizerLanguages().ok()?;
    let mut tags: Vec<String> = languages.into_iter().filter_map(|language| language.LanguageTag().ok()).map(|tag| tag.to_string()).collect();
    tags.sort();
    Some(format!("winocr:{}", tags.join(",")))
}

#[cfg(target_os = "linux")]
pub(crate) fn engine_label() -> Option<String> {
    let languages = tesseract_languages()?;
    Some(format!("tesseract:{}", languages.join("+")))
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn engine_label() -> Option<String> {
    None
}

/// Settings' hint when there's no reader for the text index.
pub(crate) fn unavailable_hint() -> Option<String> {
    if engine_label().is_some() {
        return None;
    }
    if cfg!(windows) {
        Some(t!("Windows has no text recognition for your languages. Add a language with Optical character recognition in Settings > Time & language > Language & region."))
    } else if cfg!(target_os = "linux") {
        Some(t!("Install tesseract-ocr to search text in images."))
    } else {
        Some(t!("Text in images can’t be read on this system."))
    }
}

#[cfg(windows)]
fn read(path: &Path, _background: bool) -> Reading {
    match windows_ocr(path) {
        Ok(Some(text)) if !tidy(&text).is_empty() => Reading::Text(tidy(&text)),
        Ok(Some(_)) => Reading::Nothing,
        Ok(None) => Reading::Unavailable(t!("Windows has no text recognition for your languages. Add a language with Optical character recognition in Settings > Time & language > Language & region.")),
        Err(error) => {
            log::warn!("Text recognition failed: {error}");
            Reading::Unreadable
        }
    }
}

/// None when Windows has no OCR language for the user's languages.
#[cfg(windows)]
fn windows_ocr(path: &Path) -> windows::core::Result<Option<String>> {
    let Some((result, _, _)) = windows_recognize(path)? else { return Ok(None) };
    let mut lines = Vec::new();
    for line in result.Lines()? {
        lines.push(line.Text()?.to_string());
    }
    Ok(Some(lines.join("\n")))
}

/// Windows' OCR result and the image's size in pixels; None when Windows
/// has no OCR language for the user's languages.
#[cfg(windows)]
fn windows_recognize(path: &Path) -> windows::core::Result<Option<(windows::Media::Ocr::OcrResult, f64, f64)>> {
    use windows::core::HSTRING;
    use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapDecoder, BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::{FileAccessMode, StorageFile};

    let Ok(engine) = OcrEngine::TryCreateFromUserProfileLanguages() else { return Ok(None) };
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_os_str()))?.join()?;
    let stream = file.OpenAsync(FileAccessMode::Read)?.join()?;
    let decoder = BitmapDecoder::CreateAsync(&stream)?.join()?;
    let bitmap = decoder.GetSoftwareBitmapAsync()?.join()?;
    // The OCR engine reads 8-bit gray or BGRA; screenshots are BGRA already,
    // but a PNG with another layout is converted first.
    let bitmap = if bitmap.BitmapPixelFormat()? == BitmapPixelFormat::Bgra8 {
        bitmap
    } else {
        SoftwareBitmap::ConvertWithAlpha(&bitmap, BitmapPixelFormat::Bgra8, BitmapAlphaMode::Premultiplied)?
    };
    let (width, height) = (f64::from(bitmap.PixelWidth()?), f64::from(bitmap.PixelHeight()?));
    let result = engine.RecognizeAsync(&bitmap)?.join()?;
    Ok(Some((result, width, height)))
}

/// Each OCR line's words with their places, split into pieces.
#[cfg(windows)]
fn read_pieces(path: &Path) -> Result<Vec<crate::text_format::Piece>, Reading> {
    use crate::text_format::{pieces_from_line, Word};
    let recognized = (|| -> windows::core::Result<Option<Vec<crate::text_format::Piece>>> {
        let Some((result, width, height)) = windows_recognize(path)? else { return Ok(None) };
        let mut pieces = Vec::new();
        for line in result.Lines()? {
            let mut words = Vec::new();
            for word in line.Words()? {
                let rect = word.BoundingRect()?;
                words.push(Word { text: word.Text()?.to_string(), left: f64::from(rect.X), top: f64::from(rect.Y), width: f64::from(rect.Width), height: f64::from(rect.Height) });
            }
            pieces.extend(pieces_from_line(&words, width, height));
        }
        Ok(Some(pieces))
    })();
    match recognized {
        Ok(Some(pieces)) => Ok(pieces),
        Ok(None) => Err(Reading::Unavailable(t!("Windows has no text recognition for your languages. Add a language with Optical character recognition in Settings > Time & language > Language & region."))),
        Err(error) => {
            log::warn!("Text recognition failed: {error}");
            Err(Reading::Unreadable)
        }
    }
}

/// Each line the engine read, as its words with their boxes in pixels
/// (the sensitive info check, `crate::sensitive`).
#[cfg(windows)]
pub(crate) fn read_lines(path: &Path) -> Result<Vec<Vec<crate::text_format::Word>>, Reading> {
    use crate::text_format::Word;
    let recognized = (|| -> windows::core::Result<Option<Vec<Vec<Word>>>> {
        let Some((result, _, _)) = windows_recognize(path)? else { return Ok(None) };
        let mut lines = Vec::new();
        for line in result.Lines()? {
            let mut words = Vec::new();
            for word in line.Words()? {
                let rect = word.BoundingRect()?;
                words.push(Word { text: word.Text()?.to_string(), left: f64::from(rect.X), top: f64::from(rect.Y), width: f64::from(rect.Width), height: f64::from(rect.Height) });
            }
            lines.push(words);
        }
        Ok(Some(lines))
    })();
    match recognized {
        Ok(Some(lines)) => Ok(lines),
        Ok(None) => Err(Reading::Nothing),
        Err(error) => {
            log::warn!("Text recognition failed: {error}");
            Err(Reading::Unreadable)
        }
    }
}

/// The languages Tesseract has installed, or None when it isn't there.
#[cfg(target_os = "linux")]
fn tesseract_languages() -> Option<Vec<String>> {
    let output = std::process::Command::new("tesseract").arg("--list-langs").output().ok()?;
    let mut languages: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .skip(1)
        .map(str::trim)
        .filter(|language| !language.is_empty() && *language != "osd")
        .map(str::to_string)
        .collect();
    languages.sort();
    Some(languages)
}

#[cfg(target_os = "linux")]
fn read(path: &Path, background: bool) -> Reading {
    match tesseract(path, background, false) {
        Ok(output) => {
            let text = tidy(&output);
            if text.is_empty() {
                Reading::Nothing
            } else {
                Reading::Text(text)
            }
        }
        Err(reading) => reading,
    }
}

/// Tesseract's words with their places (`tsv`), split into pieces.
#[cfg(target_os = "linux")]
fn read_pieces(path: &Path) -> Result<Vec<crate::text_format::Piece>, Reading> {
    tesseract(path, false, true).map(|tsv| crate::text_format::pieces_from_tsv(&tsv))
}

/// Tesseract's lines of words with their places.
#[cfg(target_os = "linux")]
pub(crate) fn read_lines(path: &Path) -> Result<Vec<Vec<crate::text_format::Word>>, Reading> {
    tesseract(path, false, true).map(|tsv| crate::text_format::lines_from_tsv(&tsv).2)
}

/// Runs `tesseract <image> stdout` (plus `tsv` for words with their
/// places) in all the installed languages, English at least.
#[cfg(target_os = "linux")]
fn tesseract(path: &Path, background: bool, tsv: bool) -> Result<String, Reading> {
    let languages = tesseract_languages().unwrap_or_default();
    // Leptonica doesn't read every format: a WebP or the like is turned
    // into a PNG first; one the image crate can't decode either is skipped.
    let converted = convert_for_tesseract(path);
    let input = match &converted {
        Some(Ok(png)) => png.as_path(),
        Some(Err(())) => return Err(Reading::Unreadable),
        None => path,
    };
    // The text index reads in the background: Tesseract runs niced.
    let mut command = if background {
        let mut command = std::process::Command::new("nice");
        command.args(["-n", "10", "tesseract"]);
        command
    } else {
        std::process::Command::new("tesseract")
    };
    // One thread: Tesseract's OpenMP threads make a screenshot take 5-10 s
    // instead of under 1 s on a 4-core VM, past the sensitive info check's
    // `sensitive::TIME_LIMIT`.
    command.env("OMP_THREAD_LIMIT", "1");
    command.arg(input).arg("stdout");
    if !languages.is_empty() {
        command.arg("-l").arg(languages.join("+"));
    }
    if tsv {
        command.arg("tsv");
    }
    let output = command.output();
    if let Some(Ok(png)) = &converted {
        let _ = std::fs::remove_file(png);
    }
    match output {
        Err(_) => Err(Reading::Unavailable(t!("Install Tesseract (the tesseract-ocr package) to copy text from the screen, then try again."))),
        Ok(output) if !output.status.success() => {
            log::warn!("tesseract: {}", String::from_utf8_lossy(&output.stderr).trim());
            Err(Reading::Nothing)
        }
        Ok(output) => Ok(String::from_utf8_lossy(&output.stdout).into_owned()),
    }
}

/// A PNG copy of an image Tesseract can't open itself (WebP, AVIF, HEIC
/// by magic number), or None when it can.
#[cfg(target_os = "linux")]
fn convert_for_tesseract(path: &Path) -> Option<Result<std::path::PathBuf, ()>> {
    use std::io::Read as _;
    let mut head = [0u8; 16];
    let read = std::fs::File::open(path).and_then(|mut file| file.read(&mut head)).unwrap_or(0);
    let head = &head[..read];
    let webp = head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP";
    let iso_media = head.len() >= 12 && &head[4..8] == b"ftyp";
    if !webp && !iso_media {
        return None;
    }
    let png = path.with_extension("ocr.png");
    Some(image::open(path).ok().and_then(|picture| picture.save_with_format(&png, image::ImageFormat::Png).ok()).map(|()| png).ok_or(()))
}

/// The Mac app reads text itself; the desktop app built for the Mac is only
/// for development.
#[cfg(not(any(windows, target_os = "linux")))]
fn read(_path: &Path, _background: bool) -> Reading {
    Reading::Nothing
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn read_lines(_path: &Path) -> Result<Vec<Vec<crate::text_format::Word>>, Reading> {
    Err(Reading::Nothing)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn read_pieces(_path: &Path) -> Result<Vec<crate::text_format::Piece>, Reading> {
    Err(Reading::Nothing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tidies_lines() {
        assert_eq!(tidy("  first  \n\n second\r\n   \nthird"), "  first\n second\nthird");
        assert_eq!(tidy("\n \n"), "");
    }
}
