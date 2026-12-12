//! The result card of Copy Text from Screen and Read QR Code (the Mac
//! repo's docs/text-from-screen.md and docs/qr-from-screen.md): a small
//! window in the bottom-right corner of the screen with the pointer, in
//! place of the notification and the dialog.
//!
//! - Text: it's on the clipboard already. The card shows how many lines, a
//!   preview of what was copied and a Plain Text / Markdown / JSON switch
//!   that copies it again in that format (the setting stays as it is). It
//!   goes after 8 seconds unless the pointer is on it.
//! - QR codes: what they say, with Copy and, for one web link, Open Link.
//!   It stays until a choice, Close or Esc. Closed without copying, the
//!   clipboard goes back to what it held before the snipping bar.
//! - Nothing read: the title and a hint.

use std::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_opener::OpenerExt;

use crate::core::SharedCore;
use crate::text_format::TextFormat;

pub const WINDOW: &str = "screen-read";
/// Sent when a new result replaces the one shown.
pub const EVENT_CHANGED: &str = "screen-read-changed";
const CARD_WIDTH: f64 = 380.0;
const MARGIN: f64 = 16.0;

/// The texts a reading can be copied as; None where that format couldn't
/// be made.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Formats {
    pub plain: Option<String>,
    pub markdown: Option<String>,
    pub json: Option<String>,
}

impl Formats {
    pub fn get(&self, format: TextFormat) -> Option<&String> {
        match format {
            TextFormat::Plain => self.plain.as_ref(),
            TextFormat::Markdown => self.markdown.as_ref(),
            TextFormat::Json => self.json.as_ref(),
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Result {
    /// `format` is the one on the clipboard; `lines` were read.
    Text { lines: usize, format: TextFormat, formats: Formats },
    /// `link` when there's one code and it's a web link.
    Qr { codes: Vec<String>, link: Option<String>, host: Option<String> },
    Nothing { title: String, hint: String },
}

struct Pending {
    result: Result,
    snapshot: crate::win32::Snapshot,
    copied: bool,
}

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

/// Shows `result` (a card already there shows this one instead).
pub fn show(core: &SharedCore, result: Result, snapshot: crate::win32::Snapshot) {
    let copied = matches!(result, Result::Text { .. });
    let replaced = PENDING.lock().unwrap().replace(Pending { result, snapshot, copied });
    if let Some(previous) = replaced {
        restore_unless_copied(previous);
    }
    let app = core.app.clone();
    tauri::async_runtime::spawn(async move {
        if let Some(window) = app.get_webview_window(WINDOW) {
            use tauri::Emitter;
            let _ = app.emit(EVENT_CHANGED, ());
            let _ = window.show();
            return;
        }
        let built = WebviewWindowBuilder::new(&app, WINDOW, WebviewUrl::App("index.html#/screen-read".into()))
            .title("Aktar")
            .decorations(false)
            .resizable(false)
            .maximizable(false)
            .minimizable(false)
            .skip_taskbar(true)
            .always_on_top(true)
            .transparent(true)
            .shadow(false)
            .focused(false)
            .visible(false)
            .inner_size(CARD_WIDTH, 160.0)
            .build();
        match built {
            #[cfg_attr(not(windows), allow(unused_variables))]
            Ok(window) => {
                #[cfg(windows)]
                if let Ok(hwnd) = window.hwnd() {
                    crate::system::make_tool_window(hwnd.0);
                }
            }
            Err(error) => log::error!("Could not show the screen reading card: {error}"),
        }
    });
}

/// The result shown, for the card's page.
pub fn current() -> Option<Result> {
    PENDING.lock().unwrap().as_ref().map(|pending| pending.result.clone())
}

/// Copy: the text in `format` (text), or every code, one per line.
pub fn copy(format: Option<TextFormat>) -> bool {
    let mut pending = PENDING.lock().unwrap();
    let Some(pending) = pending.as_mut() else { return false };
    let text = match &pending.result {
        Result::Text { formats, format: shown, .. } => formats.get(format.unwrap_or(*shown)).cloned(),
        Result::Qr { codes, .. } => Some(codes.join("\n")),
        Result::Nothing { .. } => None,
    };
    let Some(text) = text else { return false };
    crate::clipboard::copy(&text);
    pending.copied = true;
    if let (Result::Text { format: shown, .. }, Some(format)) = (&mut pending.result, format) {
        *shown = format;
    }
    true
}

/// Open Link: only the web link the card was made with.
pub fn open_link(app: &AppHandle) {
    let link = match current() {
        Some(Result::Qr { link: Some(link), .. }) => link,
        _ => return,
    };
    if let Err(error) = app.opener().open_url(link, None::<&str>) {
        log::warn!("Could not open the QR code's link: {error}");
    }
}

/// The card goes; the clipboard comes back unless something was copied.
pub fn close(app: &AppHandle) {
    if let Some(pending) = PENDING.lock().unwrap().take() {
        restore_unless_copied(pending);
    }
    if let Some(window) = app.get_webview_window(WINDOW) {
        let _ = window.destroy();
    }
}

fn restore_unless_copied(pending: Pending) {
    if pending.copied {
        return;
    }
    if let crate::win32::Snapshot::Kept(kept) = &pending.snapshot {
        crate::win32::restore(kept);
    }
}

/// The page measured itself: the card takes that height (logical pixels)
/// in the bottom-right corner of the screen with the pointer.
pub fn place(app: &AppHandle, height: f64) {
    let Some(window) = app.get_webview_window(WINDOW) else { return };
    let (left, top, width, available_height) = crate::captures::ui::monitor_area(app, None);
    let scale = app.monitor_from_point(f64::from(left), f64::from(top)).ok().flatten().map_or(1.0, |monitor| monitor.scale_factor());
    let size = PhysicalSize::new((CARD_WIDTH * scale) as u32, (height.max(60.0) * scale) as u32);
    let margin = (MARGIN * scale) as i32;
    let position = PhysicalPosition::new(left + width as i32 - size.width as i32 - margin, top + available_height as i32 - size.height as i32 - margin);
    let _ = window.set_size(size);
    let _ = window.set_position(position);
    if !window.is_visible().unwrap_or(false) {
        let _ = window.show();
        // Codes wait for a choice, so Esc and Enter work at once; copied
        // text leaves the app that was in front where it is.
        if !matches!(current(), Some(Result::Text { .. })) {
            let _ = window.set_focus();
        }
    }
}

/// The host of a web link, for the card's subtitle.
pub fn host(link: &str) -> Option<String> {
    url::Url::parse(link).ok()?.host_str().map(str::to_string)
}

pub mod commands {
    use super::*;
    use tauri::State;

    type Core<'a> = State<'a, SharedCore>;

    #[tauri::command]
    pub fn screen_read_current() -> Option<Result> {
        current()
    }

    #[tauri::command]
    pub fn screen_read_copy(format: Option<TextFormat>) -> bool {
        copy(format)
    }

    #[tauri::command]
    pub fn screen_read_open_link(core: Core) {
        open_link(&core.app);
        close(&core.app);
    }

    #[tauri::command]
    pub fn screen_read_close(core: Core) {
        close(&core.app);
    }

    #[tauri::command]
    pub fn screen_read_place(core: Core, height: f64) {
        place(&core.app, height);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_pick_and_results_serialize() {
        let formats = Formats { plain: Some("a\tb".into()), markdown: None, json: Some("[]".into()) };
        assert_eq!(formats.get(TextFormat::Plain).map(String::as_str), Some("a\tb"));
        assert!(formats.get(TextFormat::Markdown).is_none());
        let text = serde_json::to_value(Result::Text { lines: 2, format: TextFormat::Plain, formats }).unwrap();
        assert_eq!(text["kind"], "text");
        assert_eq!(text["formats"]["json"], "[]");
        let qr = serde_json::to_value(Result::Qr { codes: vec!["x".into()], link: None, host: None }).unwrap();
        assert_eq!(qr["kind"], "qr");
        assert_eq!(host("https://getaktar.com/a?b").as_deref(), Some("getaktar.com"));
    }
}
