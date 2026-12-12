//! The windows around a capture (the Mac repo's docs/capture-editor.md):
//! the editor, pins (always on top, at the capture's place), the quick
//! access card in the bottom-left corner of the screen with the pointer,
//! and the capture delay's countdown near the pointer.
//!
//! Like the app's other windows, they're created from the async runtime
//! (creating a webview on the UI thread deadlocks on Windows).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::t;

pub const EDITOR_PREFIX: &str = "editor-";
pub const PIN_PREFIX: &str = "pin-";
pub const QUICK_ACCESS: &str = "quick-access";
pub const COUNTDOWN: &str = "capture-countdown";
/// Emitted when the quick access stack changed.
pub const EVENT_QUICK_ACCESS: &str = "quick-access-changed";
/// The most cards the quick access stack holds; an older one makes way.
pub const QUICK_ACCESS_MAX: usize = 4;
/// The card's width, in logical pixels.
const CARD_WIDTH: f64 = 340.0;
/// Its distance from the screen's edges, in logical pixels.
const MARGIN: f64 = 16.0;

static QUICK_IDS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static PINS: AtomicUsize = AtomicUsize::new(0);

pub fn query_value(value: &str) -> String {
    percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC).to_string()
}

/// The editor for a capture; with `record_id` (Edit Again), saving
/// replaces that upload's file. One editor per capture.
pub fn open_editor(app: &AppHandle, capture_id: &str, record_id: Option<&str>) {
    if !super::is_capture_id(capture_id) {
        return;
    }
    let app = app.clone();
    let capture_id = capture_id.to_string();
    let record_id = record_id.map(str::to_string);
    tauri::async_runtime::spawn(async move {
        crate::panel::hide(&app);
        let label = format!("{EDITOR_PREFIX}{}", capture_id.to_ascii_lowercase());
        if let Some(window) = app.get_webview_window(&label) {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
            return;
        }
        let mut route = format!("index.html#/editor?capture={}", query_value(&capture_id));
        if let Some(record) = &record_id {
            route.push_str(&format!("&record={}", query_value(record)));
        }
        let built = WebviewWindowBuilder::new(&app, &label, WebviewUrl::App(route.into()))
            .title(format!("{} - Aktar", t!("Edit Capture")))
            .background_color(crate::windows::background_color())
            .inner_size(1100.0, 760.0)
            .min_inner_size(760.0, 480.0)
            .center()
            .build();
        match built {
            Ok(window) => {
                let _ = window.set_focus();
            }
            Err(error) => log::error!("Could not open the editor: {error}"),
        }
    });
}

pub const VIDEO_EDITOR_PREFIX: &str = "video-editor-";

/// The trim editor for a recording (the Mac repo's
/// docs/recording-tools.md, part 3); with `record_id` (Edit Again), saving
/// replaces that upload's file. One per capture.
pub fn open_video_editor(app: &AppHandle, capture_id: &str, record_id: Option<&str>) {
    if !super::is_capture_id(capture_id) {
        return;
    }
    let app = app.clone();
    let capture_id = capture_id.to_string();
    let record_id = record_id.map(str::to_string);
    tauri::async_runtime::spawn(async move {
        crate::panel::hide(&app);
        let label = format!("{VIDEO_EDITOR_PREFIX}{}", capture_id.to_ascii_lowercase());
        if let Some(window) = app.get_webview_window(&label) {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
            return;
        }
        let mut route = format!("index.html#/video-editor?capture={}", query_value(&capture_id));
        if let Some(record) = &record_id {
            route.push_str(&format!("&record={}", query_value(record)));
        }
        let built = WebviewWindowBuilder::new(&app, &label, WebviewUrl::App(route.into()))
            .title(format!("{} - Aktar", t!("Edit Video")))
            .background_color(crate::windows::background_color())
            .inner_size(1100.0, 720.0)
            .min_inner_size(760.0, 520.0)
            .center()
            .build();
        match built {
            Ok(window) => {
                let _ = window.set_focus();
            }
            Err(error) => log::error!("Could not open the trim editor: {error}"),
        }
    });
}

/// Pins a capture's current image on screen: at `place` (physical pixels
/// of the virtual screen, from the overlay), else centered, at 100%.
pub fn open_pin(app: &AppHandle, capture_id: &str, place: Option<(i32, i32, u32, u32)>) {
    let core = crate::core::core(app);
    let Some(path) = core.captures.current_image(capture_id) else { return };
    let Ok((width, height)) = image::image_dimensions(&path) else { return };
    let app = app.clone();
    let capture_id = capture_id.to_string();
    tauri::async_runtime::spawn(async move {
        let label = format!("{PIN_PREFIX}{}", PINS.fetch_add(1, Ordering::SeqCst) + 1);
        let route = format!("index.html#/pin?capture={}", query_value(&capture_id));
        let menu_label = label.clone();
        // At 100% of the screen it was taken on: one image pixel per
        // physical pixel. Never bigger than the monitor.
        let (left, top, available_width, available_height) = monitor_area(&app, place.map(|(x, y, _, _)| (x, y)));
        let fit = (f64::from(available_width) * 0.95 / f64::from(width)).min(f64::from(available_height) * 0.95 / f64::from(height)).min(1.0);
        let size = PhysicalSize::new(((f64::from(width) * fit) as u32).max(16), ((f64::from(height) * fit) as u32).max(16));
        let position = match place {
            Some((x, y, _, _)) => PhysicalPosition::new(x, y),
            None => PhysicalPosition::new(
                left + (available_width.saturating_sub(size.width) / 2) as i32,
                top + (available_height.saturating_sub(size.height) / 2) as i32,
            ),
        };
        // Built at its size: GTK keeps a window that can't be resized at
        // the size it was built with (800 × 600 otherwise) and ignores
        // set_size on it.
        let scale = app
            .monitor_from_point(f64::from(position.x), f64::from(position.y))
            .ok()
            .flatten()
            .map_or(1.0, |monitor| monitor.scale_factor());
        let built = WebviewWindowBuilder::new(&app, &label, WebviewUrl::App(route.into()))
            .title("Aktar")
            .inner_size(f64::from(size.width) / scale, f64::from(size.height) / scale)
            .decorations(false)
            .resizable(false)
            .maximizable(false)
            .minimizable(false)
            .skip_taskbar(true)
            .always_on_top(true)
            .transparent(true)
            .shadow(false)
            .visible(false)
            .on_menu_event(move |window, event| pin_menu_action(window.app_handle(), &menu_label, event.id().as_ref()))
            .build();
        let window = match built {
            Ok(window) => window,
            Err(error) => {
                log::error!("Could not pin the capture: {error}");
                return;
            }
        };
        #[cfg(windows)]
        if let Ok(hwnd) = window.hwnd() {
            crate::system::make_tool_window(hwnd.0);
        }
        let _ = window.set_position(position);
        let _ = window.set_size(size);
        let _ = window.set_position(position);
        let _ = window.show();
        let _ = window.set_focus();
    });
}

/// The pin's context menu: Copy, Upload, Edit, Save As…, Close.
pub fn show_pin_menu(window: &WebviewWindow) -> tauri::Result<()> {
    let app = window.app_handle();
    let menu = Menu::with_items(
        app,
        &[
            &MenuItem::with_id(app, "pin-copy", t!("Copy"), true, None::<&str>)?,
            &MenuItem::with_id(app, "pin-upload", t!("Upload"), true, None::<&str>)?,
            &MenuItem::with_id(app, "pin-edit", t!("Edit"), true, None::<&str>)?,
            &MenuItem::with_id(app, "pin-save", t!("Save As…"), true, None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, "pin-close", t!("Close"), true, None::<&str>)?,
        ],
    )?;
    window.popup_menu(&menu)
}

/// The capture a pin shows, from its page's address.
fn pin_capture(window: &WebviewWindow) -> Option<String> {
    let url = window.url().ok()?;
    let fragment = url.fragment()?;
    let (_, query) = fragment.split_once('?')?;
    url::form_urlencoded::parse(query.as_bytes()).find(|(key, _)| key == "capture").map(|(_, value)| value.into_owned())
}

fn pin_menu_action(app: &AppHandle, label: &str, id: &str) {
    let Some(window) = app.get_webview_window(label) else { return };
    if id == "pin-close" {
        let _ = window.destroy();
        return;
    }
    let Some(capture_id) = pin_capture(&window) else { return };
    let action = match id {
        "pin-copy" => "copy",
        "pin-upload" => "upload",
        "pin-edit" => "edit",
        "pin-save" => "save",
        _ => return,
    };
    let core = crate::core::core(app);
    tauri::async_runtime::spawn(async move {
        if let Err(error) = super::run_action(&core, &capture_id, action, Default::default()).await {
            crate::uploads::show_notification(&core, &t!("Capture"), &error);
        }
    });
}

/// The monitor at `point` (physical), else the one with the pointer, else
/// the primary one: its work area's left, top, width and height.
pub(crate) fn monitor_area(app: &AppHandle, point: Option<(i32, i32)>) -> (i32, i32, u32, u32) {
    let point = point.or_else(|| app.cursor_position().ok().map(|cursor| (cursor.x as i32, cursor.y as i32)));
    let monitor = point
        .and_then(|(x, y)| app.monitor_from_point(f64::from(x), f64::from(y)).ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten());
    match monitor {
        Some(monitor) => {
            let area = monitor.work_area();
            (area.position.x, area.position.y, area.size.width, area.size.height)
        }
        None => (0, 0, 1280, 800),
    }
}

/// Adds a capture to the quick access stack (the newest at the bottom,
/// at most four) and shows it.
pub fn show_quick_access(app: &AppHandle, capture_id: &str) {
    {
        let mut ids = QUICK_IDS.lock().unwrap();
        ids.retain(|id| id != capture_id);
        ids.push(capture_id.to_string());
        while ids.len() > QUICK_ACCESS_MAX {
            ids.remove(0);
        }
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if app.get_webview_window(QUICK_ACCESS).is_some() {
            let _ = app.emit(EVENT_QUICK_ACCESS, ());
            return;
        }
        let built = WebviewWindowBuilder::new(&app, QUICK_ACCESS, WebviewUrl::App("index.html#/quick-access".into()))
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
            .inner_size(CARD_WIDTH, 120.0)
            .build();
        match built {
            Ok(window) => {
                #[cfg(windows)]
                if let Ok(hwnd) = window.hwnd() {
                    crate::system::make_tool_window(hwnd.0);
                }
                let _ = window;
            }
            Err(error) => log::error!("Could not show the quick access card: {error}"),
        }
    });
}

/// The captures in the quick access stack, oldest first.
pub fn quick_access_ids() -> Vec<String> {
    QUICK_IDS.lock().unwrap().clone()
}

/// A card closed (its × or the 6 seconds): the window goes with the last.
pub fn dismiss_quick_access(app: &AppHandle, capture_id: Option<&str>) {
    let empty = {
        let mut ids = QUICK_IDS.lock().unwrap();
        match capture_id {
            Some(id) => ids.retain(|kept| kept != id),
            None => ids.clear(),
        }
        ids.is_empty()
    };
    if empty {
        if let Some(window) = app.get_webview_window(QUICK_ACCESS) {
            let _ = window.destroy();
        }
    } else {
        let _ = app.emit(EVENT_QUICK_ACCESS, ());
    }
}

/// The card's page measured itself: the window takes that height (logical
/// pixels) in the bottom-left corner of the screen with the pointer.
pub fn place_quick_access(app: &AppHandle, height: f64) {
    let Some(window) = app.get_webview_window(QUICK_ACCESS) else { return };
    let (left, top, _, available_height) = monitor_area(app, None);
    let scale = app
        .monitor_from_point(f64::from(left), f64::from(top))
        .ok()
        .flatten()
        .map_or(1.0, |monitor| monitor.scale_factor());
    let size = PhysicalSize::new((CARD_WIDTH * scale) as u32, (height.max(40.0) * scale) as u32);
    let margin = (MARGIN * scale) as i32;
    let position = PhysicalPosition::new(left + margin, top + available_height as i32 - size.height as i32 - margin);
    let _ = window.set_position(position);
    let _ = window.set_size(size);
    let _ = window.set_position(position);
    if !window.is_visible().unwrap_or(false) {
        let _ = window.show();
    }
}

/// Counts the capture delay down near the pointer, then closes the
/// countdown and gives the screen a moment to redraw without it.
pub async fn countdown(app: &AppHandle, seconds: u32) {
    let route = format!("index.html#/countdown?s={seconds}");
    let built = WebviewWindowBuilder::new(app, COUNTDOWN, WebviewUrl::App(route.into()))
        .title("Aktar")
        .decorations(false)
        .resizable(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .transparent(true)
        .shadow(false)
        .focused(false)
        .visible(false)
        .inner_size(88.0, 88.0)
        .build();
    if let Ok(window) = &built {
        #[cfg(windows)]
        if let Ok(hwnd) = window.hwnd() {
            crate::system::make_tool_window(hwnd.0);
        }
        if let Ok(cursor) = app.cursor_position() {
            let scale = window.scale_factor().unwrap_or(1.0);
            let offset = (24.0 * scale) as i32;
            let _ = window.set_position(PhysicalPosition::new(cursor.x as i32 + offset, cursor.y as i32 + offset));
        }
        let _ = window.show();
    }
    tokio::time::sleep(Duration::from_secs(u64::from(seconds))).await;
    if let Some(window) = app.get_webview_window(COUNTDOWN) {
        let _ = window.destroy();
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
}

/// Drags a capture's image out of the quick access card as a file (a
/// copy named like the capture, so the other app gets a proper name).
pub fn drag_out(app: &AppHandle, window: &WebviewWindow, capture_id: &str) -> Result<(), String> {
    let core = crate::core::core(app);
    let created_at = core.captures.list().into_iter().find(|(id, _)| id == capture_id).map_or(0, |(_, at)| at);
    let folder = std::env::temp_dir().join("Aktar").join("drag").join(capture_id);
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    // A recording drags its video, named as it's uploaded.
    // A GIF recording drags its GIF once it was made (Copy or Save made it).
    let video = core.captures.current_video(capture_id).map(|video| core.captures.gif(capture_id).unwrap_or(video));
    let (source, name) = match video {
        Some(video) => {
            let extension = video.extension().and_then(|extension| extension.to_str()).unwrap_or("mp4").to_string();
            (video, crate::recording::filename(created_at, &extension))
        }
        None => (core.captures.current_image(capture_id).ok_or_else(|| t!("This capture is no longer on this PC."))?, super::capture_filename(created_at)),
    };
    let copy = folder.join(name);
    std::fs::copy(&source, &copy).map_err(|error| error.to_string())?;
    let window = window.clone();
    app.run_on_main_thread(move || {
        #[cfg(windows)]
        {
            // OLE drags from the window under the pointer; it needs none.
            let _ = &window;
            if let Err(error) = super::drag_windows::drag_file(&copy) {
                log::warn!("Could not drag the capture: {error}");
            }
        }
        #[cfg(target_os = "linux")]
        super::grab_linux::drag_file(&window, &copy);
        #[cfg(not(any(windows, target_os = "linux")))]
        let _ = (&window, &copy);
    })
    .map_err(|error| error.to_string())
}
