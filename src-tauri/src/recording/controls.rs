//! The windows around a recording (the Mac repo's docs/screen-recording.md,
//! "While recording"): a small control bar beside the area (the time,
//! Pause, Stop, Cancel and the microphone; src/windows/capture/
//! RecordingBar.tsx) and a thin border around an area, outside it. On
//! Windows both are kept out of every screen capture, the recording
//! included (`exclude_from_capture`). Linux has no way to keep a window
//! out of a recording, so the bar is only shown where it stays out of it:
//! on X11 beside an area or a window with room for it, never for a whole
//! screen and never on Wayland (the compositor places it, often in the
//! middle). The tray's red dot, the Record shortcut and the panel's Record
//! button control the recording then. The border is outside the area on
//! X11; Wayland has none.

use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

use super::session::Session;
use super::Target;
use crate::captures::overlay::Area;
use crate::core::SharedCore;
use crate::t;

pub const BAR: &str = "recording-bar";
pub const BORDER: &str = "recording-border";
/// The bar's size in logical pixels.
const BAR_SIZE: (f64, f64) = (300.0, 44.0);
/// The border's width and its gap to the area, in physical pixels.
const BORDER_WIDTH: i32 = 3;
const GAP: i32 = 8;

/// Where the bar goes (physical pixels): under the area, else above it,
/// else inside its bottom edge; on the area's monitor, centered on it.
pub fn bar_place(area: Area, monitor: Area, size: (i32, i32)) -> (i32, i32) {
    let (width, height) = size;
    let x = (area.x + area.width / 2 - width / 2).clamp(monitor.x, (monitor.x + monitor.width - width).max(monitor.x));
    let bottom = monitor.y + monitor.height;
    if area.y + area.height + GAP + height <= bottom {
        return (x, area.y + area.height + GAP);
    }
    if area.y - GAP - height >= monitor.y {
        return (x, area.y - GAP - height);
    }
    (x, (area.y + area.height - height - GAP).max(monitor.y))
}

/// The border's frame: the area grown by the gap and the border's width.
pub fn border_frame(area: Area) -> Area {
    let grow = BORDER_WIDTH + 1;
    Area { x: area.x - grow, y: area.y - grow, width: area.width + 2 * grow, height: area.height + 2 * grow }
}

/// Whether a bar at `place` of `size` covers part of `frame`, what's
/// recorded (all physical pixels).
pub fn bar_is_recorded(place: (i32, i32), size: (i32, i32), frame: Area) -> bool {
    let (x, y) = place;
    x < frame.x + frame.width && frame.x < x + size.0 && y < frame.y + frame.height && frame.y < y + size.1
}

/// Opens the bar (and the border for an area) for `session`.
pub fn show(core: &SharedCore, session: &Session) {
    let app = core.app.clone();
    let target = session.target.clone();
    tauri::async_runtime::spawn(async move {
        close_now(&app);
        let wayland = cfg!(target_os = "linux") && is_wayland();
        let placed = match (&target, target.monitor()) {
            (Target::Portal, _) | (_, None) => None,
            (target, Some(monitor)) => target.frame().map(|frame| {
                let size = ((BAR_SIZE.0 * monitor.scale) as i32, (BAR_SIZE.1 * monitor.scale) as i32);
                (bar_place(frame, monitor.frame, size), size, frame)
            }),
        };
        let place = placed.map(|(place, _, _)| place);
        // Linux can't keep the bar out of the recording: left out where it
        // would be in it (docs/screen-recording.md, "While recording").
        let recorded = wayland || placed.is_none_or(|(place, size, frame)| bar_is_recorded(place, size, frame));
        if cfg!(target_os = "linux") && recorded {
            show_border(&app, target, wayland);
            return;
        }
        let built = WebviewWindowBuilder::new(&app, BAR, WebviewUrl::App("index.html#/recording-bar".into()))
            .title(format!("{} - Aktar", t!("Recording")))
            .inner_size(BAR_SIZE.0, BAR_SIZE.1)
            // Pinned by its minimum and maximum, not by `resizable(false)`:
            // GTK builds a window that can't be resized at least 200 pixels
            // tall, three times the bar.
            .min_inner_size(BAR_SIZE.0, BAR_SIZE.1)
            .max_inner_size(BAR_SIZE.0, BAR_SIZE.1)
            .decorations(false)
            .resizable(true)
            .maximizable(false)
            .minimizable(false)
            .skip_taskbar(true)
            .always_on_top(true)
            .focused(false)
            .visible(false)
            .background_color(crate::windows::background_color())
            .build();
        match built {
            Ok(window) => {
                if let (Some((x, y)), false) = (place, wayland) {
                    let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
                }
                exclude(&window);
                let _ = window.show();
            }
            Err(error) => log::error!("Could not open the recording bar: {error}"),
        }
        show_border(&app, target, wayland);
    });
}

/// The border: around an area only (a window or a display needs none), and
/// not on Wayland, where it can't be placed.
fn show_border(app: &AppHandle, target: Target, wayland: bool) {
    let Target::Area { area, monitor } = target else { return };
    if wayland {
        return;
    }
    let frame = border_frame(area);
    let scale = monitor.scale.max(1.0);
    let built = WebviewWindowBuilder::new(app, BORDER, WebviewUrl::App("index.html#/recording-border".into()))
        .title("Aktar")
        .inner_size(f64::from(frame.width) / scale, f64::from(frame.height) / scale)
        // As the bar: GTK won't make a window that can't be resized
        // less than 200 pixels tall, more than a short area's border.
        .min_inner_size(f64::from(frame.width) / scale, f64::from(frame.height) / scale)
        .max_inner_size(f64::from(frame.width) / scale, f64::from(frame.height) / scale)
        .decorations(false)
        .resizable(true)
        .maximizable(false)
        .minimizable(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .transparent(true)
        .shadow(false)
        .focused(false)
        .visible(false)
        .build();
    match built {
        Ok(window) => {
            let _ = window.set_position(tauri::PhysicalPosition::new(frame.x, frame.y));
            let _ = window.set_size(tauri::PhysicalSize::new(frame.width as u32, frame.height as u32));
            exclude(&window);
            let _ = window.show();
            // After show: on Linux the window has no GDK window before
            // it's shown, and tao unwraps it (the app aborted).
            let _ = window.set_ignore_cursor_events(true);
        }
        Err(error) => log::warn!("Could not open the recording border: {error}"),
    }
}

#[cfg(target_os = "linux")]
fn is_wayland() -> bool {
    crate::linux::is_wayland()
}

#[cfg(not(target_os = "linux"))]
fn is_wayland() -> bool {
    false
}

/// Keeps a window out of screen captures, the recording's too.
fn exclude(window: &tauri::WebviewWindow) {
    #[cfg(windows)]
    if let Ok(hwnd) = window.hwnd() {
        crate::captures::exclude_from_capture(hwnd.0 as isize);
    }
    #[cfg(not(windows))]
    let _ = window;
}

fn close_now(app: &AppHandle) {
    for label in [BAR, BORDER] {
        if let Some(window) = app.get_webview_window(label) {
            let _ = window.destroy();
        }
    }
}

/// Closes the bar and the border (and what part 2 of
/// docs/recording-tools.md drew into the recording).
pub fn close(app: &AppHandle) {
    super::tools::close(app);
    let app = app.clone();
    tauri::async_runtime::spawn(async move { close_now(&app) });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_is_left_out_where_it_would_be_recorded() {
        let monitor = Area { x: 0, y: 0, width: 1920, height: 1080 };
        let size = (300, 44);
        // Beside an area with room under it: outside what's recorded.
        let area = Area { x: 100, y: 100, width: 400, height: 300 };
        assert!(!bar_is_recorded(bar_place(area, monitor, size), size, area));
        // A whole screen, or an area with no room around it: inside.
        assert!(bar_is_recorded(bar_place(monitor, monitor, size), size, monitor));
        let tall = Area { x: 100, y: 20, width: 400, height: 1050 };
        assert!(bar_is_recorded(bar_place(tall, monitor, size), size, tall));
        // Touching edges don't count.
        assert!(!bar_is_recorded((0, 400), size, Area { x: 0, y: 0, width: 300, height: 400 }));
        assert!(!bar_is_recorded((300, 0), size, Area { x: 0, y: 0, width: 300, height: 400 }));
    }

    #[test]
    fn the_bar_goes_under_the_area_else_above_or_inside() {
        let monitor = Area { x: 0, y: 0, width: 1920, height: 1080 };
        assert_eq!(bar_place(Area { x: 100, y: 100, width: 400, height: 300 }, monitor, (300, 44)), (150, 408));
        assert_eq!(bar_place(Area { x: 100, y: 700, width: 400, height: 370 }, monitor, (300, 44)), (150, 648));
        assert_eq!(bar_place(Area { x: 0, y: 0, width: 1920, height: 1080 }, monitor, (300, 44)), (810, 1028));
        // Kept on the monitor.
        assert_eq!(bar_place(Area { x: 1900, y: 10, width: 20, height: 20 }, monitor, (300, 44)).0, 1620);
        let second = Area { x: 1920, y: 0, width: 1280, height: 1024 };
        assert_eq!(bar_place(Area { x: 1920, y: 0, width: 100, height: 100 }, second, (300, 44)).0, 1920);
    }

    #[test]
    fn the_windows_may_listen_and_call() {
        // A window missing from the capability gets no events: the bar's
        // time and Pause/Resume would never change.
        let capability: serde_json::Value = serde_json::from_str(include_str!("../../capabilities/default.json")).unwrap();
        let windows: Vec<&str> = capability["windows"].as_array().unwrap().iter().filter_map(|label| label.as_str()).collect();
        assert!(windows.contains(&BAR) && windows.contains(&BORDER));
    }

    #[test]
    fn the_border_is_outside_the_area() {
        let frame = border_frame(Area { x: 10, y: 20, width: 100, height: 50 });
        assert_eq!(frame, Area { x: 6, y: 16, width: 108, height: 58 });
    }
}
