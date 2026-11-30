//! Read QR Code (the Mac app's docs/qr-from-screen.md): the system's
//! screenshot tool takes an area, and the QR codes in it are read here,
//! with rqrr. Nothing is uploaded. A link is never opened on its own: the
//! user picks Open Link or Copy, since a code can point anywhere.

use std::path::Path;

use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult};
use tauri_plugin_opener::OpenerExt;

use crate::core::SharedCore;
use crate::t;

/// Longer payloads are cut in the dialog; Copy takes all of it.
const SHOWN_CHARACTERS: usize = 600;

/// What the codes in the image say, in reading order (top to bottom, then
/// left to right), without repeats. Empty when there are none.
pub fn payloads(image: &image::DynamicImage) -> Vec<String> {
    let mut prepared = rqrr::PreparedImage::prepare(image.to_luma8());
    let mut found: Vec<(i32, i32, String)> = prepared
        .detect_grids()
        .into_iter()
        .filter_map(|grid| {
            let top = grid.bounds.iter().map(|point| point.y).min().unwrap_or(0);
            let left = grid.bounds.iter().map(|point| point.x).min().unwrap_or(0);
            let (_, content) = grid.decode().ok()?;
            let content = content.trim().to_string();
            (!content.is_empty()).then_some((top, left, content))
        })
        .collect();
    // Codes on about the same line count as one row.
    let row_height = (image.height() as i32 / 20).max(1);
    found.sort_by_key(|(top, left, _)| (top / row_height, *left));
    let mut seen = std::collections::HashSet::new();
    found.into_iter().map(|(_, _, content)| content).filter(|content| seen.insert(content.clone())).collect()
}

/// The payload as a link Open Link may open: http and https only, so a
/// code can't start another app through its URL scheme.
pub fn web_link(payload: &str) -> Option<String> {
    let url = url::Url::parse(payload).ok()?;
    let web = matches!(url.scheme(), "http" | "https") && url.host_str().is_some_and(|host| !host.is_empty());
    web.then(|| payload.to_string())
}

fn read_file(path: &Path) -> Vec<String> {
    image::open(path).map(|image| payloads(&image)).unwrap_or_default()
}

/// Starts it from the tray, the panel or its shortcut.
pub fn start(core: &SharedCore) {
    let core = core.clone();
    tauri::async_runtime::spawn(async move {
        let Some((input, snapshot)) = crate::capture::screenshot_for_reading(&core).await else { return };
        let path = input.path.clone();
        let codes = tauri::async_runtime::spawn_blocking(move || read_file(&path)).await.unwrap_or_default();
        if input.temporary {
            let _ = std::fs::remove_file(&input.path);
        }
        let copied = show(&core, &codes).await;
        // The snipping bar put the snip on the clipboard: what was there
        // before goes back, unless the codes were copied.
        if !copied {
            if let crate::win32::Snapshot::Kept(kept) = &snapshot {
                crate::win32::restore(kept);
            }
        }
    });
}

/// The dialog with the result. True when the text was copied.
async fn show(core: &SharedCore, codes: &[String]) -> bool {
    if codes.is_empty() {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        core.app
            .dialog()
            .message(t!("Select an area with the whole code in it, then try again."))
            .title(t!("No QR code found"))
            .kind(MessageDialogKind::Info)
            .buttons(MessageDialogButtons::Ok)
            .show(move |_| {
                let _ = sender.send(());
            });
        let _ = receiver.await;
        return false;
    }
    let text = codes.join("\n");
    let shown = if text.chars().count() > SHOWN_CHARACTERS {
        format!("{}…", text.chars().take(SHOWN_CHARACTERS).collect::<String>())
    } else {
        text.clone()
    };
    let link = if codes.len() == 1 { web_link(&codes[0]) } else { None };
    let title = if codes.len() == 1 { t!("QR code") } else { t!("{0} QR codes", codes.len()) };
    let open = t!("Open Link");
    let copy = t!("Copy");
    let buttons = match link {
        Some(_) => MessageDialogButtons::YesNoCancelCustom(open.clone(), copy.clone(), t!("Cancel")),
        None => MessageDialogButtons::OkCancelCustom(copy.clone(), t!("Cancel")),
    };
    let (sender, receiver) = tokio::sync::oneshot::channel();
    core.app.dialog().message(shown).title(title).kind(MessageDialogKind::Info).buttons(buttons).show_with_result(move |result| {
        let _ = sender.send(result);
    });
    let result = receiver.await.unwrap_or(MessageDialogResult::Cancel);
    let picked = |label: &str, plain: MessageDialogResult| result == plain || matches!(&result, MessageDialogResult::Custom(text) if text == label);
    if let Some(link) = link.filter(|_| picked(&open, MessageDialogResult::Yes)) {
        if let Err(error) = core.app.opener().open_url(link, None::<&str>) {
            log::warn!("Could not open the QR code's link: {error}");
        }
        return false;
    }
    let copy_result = if codes.len() == 1 && web_link(&codes[0]).is_some() { MessageDialogResult::No } else { MessageDialogResult::Ok };
    if picked(&copy, copy_result) {
        crate::clipboard::copy(&text);
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Codes side by side on a white image, as the qrcode crate draws them.
    fn image_with(texts: &[&str]) -> image::DynamicImage {
        let codes: Vec<image::GrayImage> = texts
            .iter()
            .map(|text| {
                let code = qrcode::QrCode::new(text.as_bytes()).unwrap();
                let (width, scale, quiet) = (code.width() as u32, 6, 4);
                let colors = code.to_colors();
                image::GrayImage::from_fn((width + quiet * 2) * scale, (width + quiet * 2) * scale, |x, y| {
                    let (column, row) = (x / scale, y / scale);
                    let inside = (quiet..quiet + width).contains(&column) && (quiet..quiet + width).contains(&row);
                    let dark = inside && colors[((row - quiet) * width + column - quiet) as usize] == qrcode::Color::Dark;
                    image::Luma([if dark { 0 } else { 255 }])
                })
            })
            .collect();
        let size = codes.iter().map(|code| code.width()).max().unwrap_or(100);
        let margin = 40;
        let width = (size + margin) * codes.len().max(1) as u32 + margin;
        let mut canvas = image::GrayImage::from_pixel(width, size + margin * 2, image::Luma([255]));
        for (index, code) in codes.iter().enumerate() {
            image::imageops::overlay(&mut canvas, code, i64::from(margin + index as u32 * (size + margin)), i64::from(margin));
        }
        image::DynamicImage::ImageLuma8(canvas)
    }

    #[test]
    fn reads_codes_in_order_without_repeats() {
        assert_eq!(payloads(&image_with(&["https://getaktar.com/"])), vec!["https://getaktar.com/"]);
        assert_eq!(payloads(&image_with(&["first", "second", "first"])), vec!["first", "second"]);
        assert!(payloads(&image_with(&[])).is_empty());
    }

    #[test]
    fn only_web_links_open() {
        assert!(web_link("https://example.com/a?b=1").is_some());
        assert!(web_link("HTTP://example.com").is_some());
        for text in ["aktar://import#x", "file:///etc/passwd", "javascript:alert(1)", "WIFI:S:home;T:WPA;P:secret;;", "https://", "just text"] {
            assert!(web_link(text).is_none(), "{text}");
        }
    }
}
