//! Copy Text from Screen (the Mac app's docs/text-from-screen.md): the
//! system's screenshot tool takes an area, its text is read on this PC, and
//! goes on the clipboard. Nothing is uploaded. Windows reads with its own
//! OCR (Windows.Media.Ocr, in the languages installed for the user); Linux
//! with Tesseract when it's installed.

use std::path::Path;

use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

use crate::core::SharedCore;
use crate::t;

/// What reading the image came to.
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
enum Reading {
    Text(String),
    Nothing,
    /// The reader itself isn't there (Tesseract on Linux, an OCR language
    /// on Windows), with what to do about it.
    Unavailable(String),
}

/// Starts it from the tray, the panel or its shortcut.
pub fn start(core: &SharedCore) {
    let core = core.clone();
    tauri::async_runtime::spawn(async move {
        let Some((input, snapshot)) = crate::capture::screenshot_for_reading(&core).await else { return };
        let path = input.path.clone();
        let reading = tauri::async_runtime::spawn_blocking(move || read(&path)).await.unwrap_or(Reading::Nothing);
        if input.temporary {
            let _ = std::fs::remove_file(&input.path);
        }
        match reading {
            Reading::Text(text) => {
                crate::clipboard::copy(&text);
                // Never the text itself: it may hold a secret and would stay
                // in the notification center.
                let lines = text.lines().count();
                let body = if lines == 1 { t!("1 line from the screen is on the clipboard.") } else { t!("{0} lines from the screen are on the clipboard.", lines) };
                crate::uploads::show_notification(&core, &t!("Text copied"), &body);
            }
            other => {
                // The snipping bar put the snip on the clipboard; what was
                // there before goes back.
                if let crate::win32::Snapshot::Kept(kept) = &snapshot {
                    crate::win32::restore(kept);
                }
                let message = match other {
                    Reading::Unavailable(message) => message,
                    _ => t!("Select an area with the text in it, then try again."),
                };
                let (sender, receiver) = tokio::sync::oneshot::channel();
                core.app.dialog().message(message).title(t!("No text found")).kind(MessageDialogKind::Info).buttons(MessageDialogButtons::Ok).show(move |_| {
                    let _ = sender.send(());
                });
                let _ = receiver.await;
            }
        }
    });
}

/// Lines with their spaces trimmed and empty ones dropped.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
fn tidy(text: &str) -> String {
    text.lines().map(str::trim_end).filter(|line| !line.trim().is_empty()).collect::<Vec<_>>().join("\n")
}

#[cfg(windows)]
fn read(path: &Path) -> Reading {
    match windows_ocr(path) {
        Ok(Some(text)) if !tidy(&text).is_empty() => Reading::Text(tidy(&text)),
        Ok(Some(_)) => Reading::Nothing,
        Ok(None) => Reading::Unavailable(t!("Windows has no text recognition for your languages. Add a language with Optical character recognition in Settings > Time & language > Language & region.")),
        Err(error) => {
            log::warn!("Text recognition failed: {error}");
            Reading::Nothing
        }
    }
}

/// None when Windows has no OCR language for the user's languages.
#[cfg(windows)]
fn windows_ocr(path: &Path) -> windows::core::Result<Option<String>> {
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
    let result = engine.RecognizeAsync(&bitmap)?.join()?;
    let mut lines = Vec::new();
    for line in result.Lines()? {
        lines.push(line.Text()?.to_string());
    }
    Ok(Some(lines.join("\n")))
}

#[cfg(target_os = "linux")]
fn read(path: &Path) -> Reading {
    // `tesseract <image> stdout` prints the text; the languages are the
    // ones installed (English at least), all of them tried together.
    let languages = std::process::Command::new("tesseract")
        .arg("--list-langs")
        .output()
        .ok()
        .map(|output| String::from_utf8_lossy(&output.stdout).lines().skip(1).filter(|l| *l != "osd").map(str::to_string).collect::<Vec<_>>())
        .unwrap_or_default();
    let mut command = std::process::Command::new("tesseract");
    command.arg(path).arg("stdout");
    if !languages.is_empty() {
        command.arg("-l").arg(languages.join("+"));
    }
    match command.output() {
        Err(_) => Reading::Unavailable(t!("Install Tesseract (the tesseract-ocr package) to copy text from the screen, then try again.")),
        Ok(output) if !output.status.success() => {
            log::warn!("tesseract: {}", String::from_utf8_lossy(&output.stderr).trim());
            Reading::Nothing
        }
        Ok(output) => {
            let text = tidy(&String::from_utf8_lossy(&output.stdout));
            if text.is_empty() {
                Reading::Nothing
            } else {
                Reading::Text(text)
            }
        }
    }
}

/// The Mac app reads text itself; the desktop app built for the Mac is only
/// for development.
#[cfg(not(any(windows, target_os = "linux")))]
fn read(_path: &Path) -> Reading {
    Reading::Nothing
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
