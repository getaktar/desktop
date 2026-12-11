//! The capture overlay (the Mac repo's docs/capture-editor.md, "Capture
//! overlay"): every monitor is frozen first (a still of each), then a
//! full-screen, borderless, topmost window per monitor draws its still
//! (src/windows/capture/Overlay.tsx), so menus and hover states stay as
//! they were. The page picks an area, a window or the whole monitor and
//! asks for one of the toolbar's actions; the PNG is cut from the still
//! here, kept in the captures folder, and handed on.
//!
//! The stills are kept in memory for as long as the overlay is up and
//! reach the pages as raw RGBA (`overlay_still`), so the magnifier and the
//! color picker read the same pixels that are saved.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::captures::AfterCapture;
use crate::core::SharedCore;
use crate::quick_share::Origin;

pub const LABEL_PREFIX: &str = "capture-overlay-";

/// One monitor's still, in physical pixels; `x`, `y` place it on the
/// virtual screen.
pub struct Still {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    pub rgba: Vec<u8>,
    /// GDK's monitor number, for a full-screen window on it.
    #[cfg(target_os = "linux")]
    pub gdk_index: i32,
}

impl Still {
    fn key(&self) -> (i32, i32, u32, u32) {
        (self.x, self.y, self.width, self.height)
    }
}

/// A rectangle in a still's pixels (or the virtual screen's).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Area {
    /// The part of `self` inside a `width` x `height` image, if any.
    pub fn clamped(self, width: u32, height: u32) -> Option<Area> {
        let left = self.x.max(0);
        let top = self.y.max(0);
        let right = (self.x.saturating_add(self.width)).min(width as i32);
        let bottom = (self.y.saturating_add(self.height)).min(height as i32);
        (right > left && bottom > top).then_some(Area { x: left, y: top, width: right - left, height: bottom - top })
    }

    /// `self` moved into a monitor's own pixels and cut to it.
    pub fn on_monitor(self, x: i32, y: i32, width: u32, height: u32) -> Option<Area> {
        Area { x: self.x - x, y: self.y - y, ..self }.clamped(width, height)
    }
}

struct Session {
    stills: Vec<Arc<Still>>,
    /// Windows to pick, front to back, on the virtual screen.
    windows: Vec<Area>,
    /// Their handles where a window can be recorded (an HWND), else 0.
    handles: Vec<u64>,
    window_mode: bool,
    /// Started as a scrolling capture (the tray's Scrolling Capture).
    scrolling: bool,
    /// Started for a recording.
    record: bool,
    origin: Option<Origin>,
    finished: Arc<tokio::sync::Notify>,
    ready: usize,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);
/// A monitor's place: left, top, width and height (physical pixels).
type MonitorPlace = (i32, i32, u32, u32);
/// "R": the last area taken, with the monitor it was on.
static LAST_AREA: Mutex<Option<(MonitorPlace, Area)>> = Mutex::new(None);
/// How long an overlay waits for the user before it gives up.
const MAX_OVERLAY: Duration = Duration::from_secs(15 * 60);

/// What the page needs to draw its monitor.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayInfo {
    pub index: usize,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    /// Windows on this monitor, front to back, in its pixels.
    pub windows: Vec<Area>,
    pub window_mode: bool,
    /// "R": the last area, when it was on this monitor.
    pub last_area: Option<Area>,
    pub after_capture: AfterCapture,
    /// Started as a scrolling capture: the area starts one.
    pub scrolling: bool,
    /// Scrolling capture can run here (not on Wayland).
    pub scrolling_available: bool,
    /// A step capture runs: the default is Add to Steps.
    pub steps: bool,
    /// Opened for recording (the Record screen shortcut, the tray): the
    /// toolbar starts in record mode.
    pub record: bool,
    /// Screen recording can run here.
    pub record_available: bool,
}

/// Freezes the screens and shows the overlay; returns once it's gone.
/// Err when the screens couldn't be read: the caller falls back to the
/// system's tool for this capture.
pub async fn run(core: &SharedCore, origin: Origin, scrolling: bool, record: bool) -> Result<(), String> {
    // The step list isn't part of the capture.
    #[cfg(target_os = "linux")]
    let hid_steps = {
        let app = core.app.clone();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let _ = core.app.run_on_main_thread(move || {
            let _ = sender.send(super::steps::hide_for_capture(&app));
        });
        let hid = receiver.await.unwrap_or(false);
        if hid {
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        hid
    };
    let grabbed = grab(&core.app).await;
    #[cfg(target_os = "linux")]
    if hid_steps {
        let app = core.app.clone();
        let _ = core.app.run_on_main_thread(move || super::steps::show_after_capture(&app));
    }
    let (stills, windows, window_mode) = grabbed?;
    let (windows, handles): (Vec<Area>, Vec<u64>) = windows.into_iter().unzip();
    if stills.is_empty() {
        return Err("No monitors".into());
    }
    let finished = Arc::new(tokio::sync::Notify::new());
    let count = stills.len();
    *SESSION.lock().unwrap() = Some(Session {
        stills: stills.into_iter().map(Arc::new).collect(),
        windows,
        handles,
        window_mode,
        scrolling,
        record,
        origin: Some(origin),
        finished: finished.clone(),
        ready: 0,
    });
    for index in 0..count {
        if let Err(error) = open_window(&core.app, index) {
            log::error!("Could not open the capture overlay: {error}");
            end(&core.app);
            return Err(error);
        }
    }
    if tokio::time::timeout(MAX_OVERLAY, finished.notified()).await.is_err() {
        end(&core.app);
    }
    Ok(())
}

fn open_window(app: &AppHandle, index: usize) -> Result<(), String> {
    let still = SESSION.lock().unwrap().as_ref().and_then(|session| session.stills.get(index).cloned()).ok_or("No still")?;
    let label = format!("{LABEL_PREFIX}{index}");
    let url = WebviewUrl::App(format!("index.html#/overlay?i={index}").into());
    let builder = WebviewWindowBuilder::new(app, &label, url)
        .title("Aktar")
        .decorations(false)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .visible(false)
        .background_color(tauri::window::Color(0, 0, 0, 255));
    #[cfg(windows)]
    let builder = builder.shadow(false);
    let window = builder.build().map_err(|error| error.to_string())?;
    #[cfg(windows)]
    {
        use tauri::{PhysicalPosition, PhysicalSize};
        if let Ok(hwnd) = window.hwnd() {
            crate::system::make_tool_window(hwnd.0);
        }
        // Moving onto a monitor of another scale resizes the window, so
        // it's sized once it's there, and placed again.
        let _ = window.set_position(PhysicalPosition::new(still.x, still.y));
        let _ = window.set_size(PhysicalSize::new(still.width, still.height));
        let _ = window.set_position(PhysicalPosition::new(still.x, still.y));
    }
    #[cfg(target_os = "linux")]
    {
        use tauri::{PhysicalPosition, PhysicalSize};
        let _ = window.set_position(PhysicalPosition::new(still.x, still.y));
        let _ = window.set_size(PhysicalSize::new(still.width, still.height));
        let gdk_index = still.gdk_index;
        let full = window.clone();
        let _ = app.run_on_main_thread(move || super::grab_linux::fullscreen_on_monitor(&full, gdk_index));
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    let _ = (&window, &still);
    Ok(())
}

/// The page drew its still: the window shows, and once every one is up
/// the one under the pointer gets the keyboard.
pub fn ready(app: &AppHandle, label: &str) {
    let Some(window) = app.get_webview_window(label) else { return };
    let _ = window.show();
    let (all, focus) = {
        let mut guard = SESSION.lock().unwrap();
        let Some(session) = guard.as_mut() else { return };
        session.ready += 1;
        let cursor = app.cursor_position().ok();
        let under = cursor.and_then(|cursor| {
            session.stills.iter().position(|still| {
                let (x, y) = (cursor.x as i32, cursor.y as i32);
                x >= still.x && y >= still.y && x < still.x + still.width as i32 && y < still.y + still.height as i32
            })
        });
        (session.ready >= session.stills.len(), under.unwrap_or(0))
    };
    let _ = window.set_focus();
    if all {
        if let Some(window) = app.get_webview_window(&format!("{LABEL_PREFIX}{focus}")) {
            let _ = window.set_focus();
        }
    }
}

/// The pointer moved onto another monitor's overlay: it takes the keys.
pub fn focus(app: &AppHandle, label: &str) {
    if let Some(window) = app.get_webview_window(label) {
        let _ = window.set_focus();
    }
}

pub fn info(core: &SharedCore, index: usize) -> Option<OverlayInfo> {
    let guard = SESSION.lock().unwrap();
    let session = guard.as_ref()?;
    let still = session.stills.get(index)?;
    let windows = if session.window_mode {
        session.windows.iter().filter_map(|frame| frame.on_monitor(still.x, still.y, still.width, still.height)).collect()
    } else {
        Vec::new()
    };
    let last_area = LAST_AREA.lock().unwrap().filter(|(monitor, _)| *monitor == still.key()).map(|(_, area)| area);
    Some(OverlayInfo {
        index,
        width: still.width,
        height: still.height,
        scale: still.scale,
        windows,
        window_mode: session.window_mode,
        last_area,
        after_capture: core.settings.get().after_capture,
        scrolling: session.scrolling,
        scrolling_available: super::scrolling::available(),
        steps: super::steps::active(),
        record: session.record,
        record_available: crate::recording::capabilities().available,
    })
}

/// The still's pixels, RGBA rows.
pub fn still_pixels(index: usize) -> Option<Arc<Still>> {
    SESSION.lock().unwrap().as_ref()?.stills.get(index).cloned()
}

/// "C": the color under the pointer as `#RRGGBB`, copied.
pub fn pick_color(index: usize, x: i32, y: i32) -> Option<String> {
    let still = still_pixels(index)?;
    let area = Area { x, y, width: 1, height: 1 }.clamped(still.width, still.height)?;
    let at = (area.y as usize * still.width as usize + area.x as usize) * 4;
    let pixel = still.rgba.get(at..at + 3)?;
    let hex = format!("#{:02X}{:02X}{:02X}", pixel[0], pixel[1], pixel[2]);
    crate::clipboard::copy(&hex);
    Some(hex)
}

/// Closes every overlay window and ends the session.
pub fn end(app: &AppHandle) -> Option<Origin> {
    let session = SESSION.lock().unwrap().take();
    for (label, window) in app.webview_windows() {
        if label.starts_with(LABEL_PREFIX) {
            let _ = window.destroy();
        }
    }
    session.map(|mut session| {
        session.finished.notify_one();
        session.origin.take().unwrap_or_default()
    })
}

/// Cuts `area` out of a still: RGBA rows.
pub fn crop(still: &Still, area: Area) -> Option<image::RgbaImage> {
    let area = area.clamped(still.width, still.height)?;
    let mut image = image::RgbaImage::new(area.width as u32, area.height as u32);
    let stride = still.width as usize * 4;
    for row in 0..area.height as usize {
        let start = (area.y as usize + row) * stride + area.x as usize * 4;
        let line = still.rgba.get(start..start + area.width as usize * 4)?;
        let target = row * area.width as usize * 4;
        image.as_mut()[target..target + line.len()].copy_from_slice(line);
    }
    Some(image)
}

/// Takes `area` of monitor `index` and runs `action` on it: `default`
/// (what "After a capture" says), `upload`, `quickAccess`, `edit`,
/// `copy`, `save`, `pin`.
pub async fn finish(core: &SharedCore, index: usize, area: Area, action: &str) -> Result<(), String> {
    let still = still_pixels(index).ok_or("The capture is over")?;
    let area = area.clamped(still.width, still.height).ok_or("Empty area")?;
    if action == "record" {
        return record(core, index, area).await;
    }
    *LAST_AREA.lock().unwrap() = Some((still.key(), area));
    let place = (still.x + area.x, still.y + area.y, area.width as u32, area.height as u32);
    let origin = end(&core.app).unwrap_or_default();
    let cropped = still.clone();
    let png = tauri::async_runtime::spawn_blocking(move || crop(&cropped, area).ok_or_else(|| "Empty area".to_string()).and_then(|image| super::encode_png(&image)))
        .await
        .map_err(|error| error.to_string())??;
    drop(still);
    let id = core.captures.create(&png).map_err(|error| error.to_string())?;
    deliver(core, &id, action, origin, Some(place)).await
}

/// Record mode: the area (or the window it's exactly the frame of, or the
/// whole monitor) of monitor `index` is recorded.
async fn record(core: &SharedCore, index: usize, area: Area) -> Result<(), String> {
    let (target, first) = {
        let guard = SESSION.lock().unwrap();
        let session = guard.as_ref().ok_or("The capture is over")?;
        let still = session.stills.get(index).ok_or("The capture is over")?;
        let monitor = crate::recording::Monitor {
            frame: Area { x: still.x, y: still.y, width: still.width as i32, height: still.height as i32 },
            scale: still.scale,
            logical: Some(logical_frame(still)),
        };
        let on_screen = Area { x: still.x + area.x, y: still.y + area.y, ..area };
        let window = session
            .windows
            .iter()
            .zip(&session.handles)
            .find(|(frame, handle)| **handle != 0 && frame.on_monitor(still.x, still.y, still.width, still.height) == Some(area))
            .map(|(frame, handle)| (*frame, *handle));
        let target = if let Some((frame, handle)) = window {
            crate::recording::Target::Window { handle, frame, monitor }
        } else if area == (Area { x: 0, y: 0, width: still.width as i32, height: still.height as i32 }) {
            crate::recording::Target::Display { monitor }
        } else {
            crate::recording::Target::Area { monitor, area: on_screen }
        };
        // The overlay's still of the area is the recording's first frame
        // (and the capture's still) until the recorder has one.
        (target, crop(still, area))
    };
    *LAST_AREA.lock().unwrap() = still_pixels(index).map(|still| (still.key(), area));
    let origin = end(&core.app).unwrap_or_default();
    // Let the overlay leave the screen before the first frame.
    tokio::time::sleep(Duration::from_millis(250)).await;
    let request = crate::recording::session::StartRequest { target, origin, requested_by: None, max_seconds: None, audio: None, still: first, format: None, tools: Default::default() };
    // The overlay is gone, so the user hears of a failure here.
    if let Err(error) = crate::recording::session::start(core, request).await {
        crate::uploads::show_notification(core, &crate::t!("Recording couldn’t start"), &error);
    }
    Ok(())
}

/// A still's monitor in logical pixels (the ScreenCast portal's).
pub(crate) fn logical_frame(still: &Still) -> Area {
    let scale = still.scale.max(1.0);
    let logical = |value: i32| (f64::from(value) / scale).round() as i32;
    Area { x: logical(still.x), y: logical(still.y), width: logical(still.width as i32), height: logical(still.height as i32) }
}

/// A new capture's action: `default` (what "After a capture" says),
/// `upload`, `quickAccess`, `edit`, `copy`, `save`, `pin` (at `place`).
pub async fn deliver(core: &SharedCore, id: &str, action: &str, origin: Origin, place: Option<(i32, i32, u32, u32)>) -> Result<(), String> {
    let after = core.settings.get().after_capture;
    let action = match action {
        // While steps are being taken, every capture is the next one.
        "default" if super::steps::active() => "addStep",
        "default" => match after {
            AfterCapture::Upload => "upload",
            AfterCapture::QuickAccess => "quickAccess",
            AfterCapture::Editor => "edit",
        },
        other => other,
    };
    let result = match action {
        "upload" => {
            let result = super::upload(core, id, origin);
            // With quick access as the setting, an uploaded capture gets
            // its card too (with Copy Link once it's up).
            if after == AfterCapture::QuickAccess {
                super::ui::show_quick_access(&core.app, id);
            }
            result
        }
        "quickAccess" => {
            super::ui::show_quick_access(&core.app, id);
            Ok(())
        }
        // Add to Steps, or the toolbar's Steps (which starts a session).
        "addStep" | "steps" => {
            super::steps::add(core, id);
            Ok(())
        }
        "pin" => {
            super::ui::open_pin(&core.app, id, place);
            Ok(())
        }
        other => super::run_action(core, id, other, origin).await,
    };
    super::changed(core);
    result
}

/// "S" (or the toolbar's Scrolling Capture): the area of monitor `index`
/// becomes a scrolling capture; the overlay goes so the screen can scroll.
pub async fn start_scrolling(core: &SharedCore, index: usize, area: Area) -> Result<(), String> {
    if !super::scrolling::available() {
        return Err(crate::t!("Not available on Wayland"));
    }
    let still = still_pixels(index).ok_or("The capture is over")?;
    let area = area.clamped(still.width, still.height).ok_or("Empty area")?;
    *LAST_AREA.lock().unwrap() = Some((still.key(), area));
    let on_screen = Area { x: still.x + area.x, y: still.y + area.y, ..area };
    let monitor = (still.x, still.y, still.width, still.height);
    let scale = still.scale;
    drop(still);
    let origin = end(&core.app).unwrap_or_default();
    super::scrolling::start(core, on_screen, monitor, scale, origin)
}

/// "R": takes the last area again, on its monitor, with the default action.
pub async fn repeat(core: &SharedCore) -> Result<bool, String> {
    let Some((monitor, area)) = *LAST_AREA.lock().unwrap() else { return Ok(false) };
    let index = SESSION.lock().unwrap().as_ref().and_then(|session| session.stills.iter().position(|still| still.key() == monitor));
    let Some(index) = index else { return Ok(false) };
    finish(core, index, area, "default").await.map(|()| true)
}

/// The stills, the windows to pick (with their handles) and whether
/// windows can be picked.
pub(crate) type Grabbed = (Vec<Still>, Vec<(Area, u64)>, bool);

#[cfg(windows)]
pub(crate) async fn grab(_app: &AppHandle) -> Result<Grabbed, String> {
    use super::grab_windows;
    tauri::async_runtime::spawn_blocking(|| {
        let windows = grab_windows::windows().into_iter().map(|frame| (Area { x: frame.x, y: frame.y, width: frame.width, height: frame.height }, frame.handle as u64)).collect();
        let stills = grab_windows::monitors()
            .into_iter()
            .filter_map(|monitor| {
                let rgba = grab_windows::grab(&monitor)?;
                Some(Still { x: monitor.x, y: monitor.y, width: monitor.width, height: monitor.height, scale: monitor.scale, rgba })
            })
            .collect::<Vec<_>>();
        if stills.is_empty() {
            return Err("The screen couldn't be read".to_string());
        }
        Ok((stills, windows, true))
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(target_os = "linux")]
pub(crate) async fn grab(app: &AppHandle) -> Result<Grabbed, String> {
    use super::grab_linux;
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let _ = sender.send(grab_linux::monitors_on_ui_thread());
    })
    .map_err(|error| error.to_string())?;
    let monitors = receiver.await.map_err(|error| error.to_string())?;
    if monitors.is_empty() {
        return Err("No monitors".into());
    }
    if crate::linux::is_wayland() {
        let path = grab_linux::portal_still().await?;
        let monitors_for_slices = monitors.clone();
        return tauri::async_runtime::spawn_blocking(move || {
            let image = image::open(&path).map_err(|error| error.to_string())?.to_rgba8();
            // The portal saved it in the Pictures folder; it's Aktar's
            // still, not the user's screenshot.
            let _ = std::fs::remove_file(&path);
            let slices = grab_linux::slices(&monitors_for_slices, image.width(), image.height());
            let stills = monitors_for_slices
                .iter()
                .zip(slices)
                .map(|(monitor, (x, y, width, height))| Still {
                    x: monitor.x,
                    y: monitor.y,
                    width,
                    height,
                    scale: f64::from(width) / f64::from(monitor.logical.2.max(1)),
                    rgba: image::imageops::crop_imm(&image, x, y, width, height).to_image().into_raw(),
                    gdk_index: monitor.index,
                })
                .collect();
            Ok((stills, Vec::new(), false))
        })
        .await
        .map_err(|error| error.to_string())?;
    }
    tauri::async_runtime::spawn_blocking(move || {
        let (pixels, frames) = grab_linux::x11_capture(&monitors)?;
        let stills = monitors
            .iter()
            .zip(pixels)
            .map(|(monitor, rgba)| Still {
                x: monitor.x,
                y: monitor.y,
                width: monitor.width,
                height: monitor.height,
                scale: monitor.scale,
                rgba,
                gdk_index: monitor.index,
            })
            .collect();
        // X11 records a window's frame as an area (no handle).
        let windows = frames.into_iter().map(|frame| (Area { x: frame.x, y: frame.y, width: frame.width, height: frame.height }, 0)).collect();
        Ok((stills, windows, true))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Only Windows and Linux have the overlay (a Mac build is for
/// development).
#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) async fn grab(_app: &AppHandle) -> Result<Grabbed, String> {
    Err("The capture overlay isn't available on this platform".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn still() -> Still {
        let rgba = (0..4 * 3).flat_map(|index| [index as u8, 0, 0, 255]).collect();
        Still {
            x: 100,
            y: 50,
            width: 4,
            height: 3,
            scale: 1.0,
            rgba,
            #[cfg(target_os = "linux")]
            gdk_index: 0,
        }
    }

    #[test]
    fn crops_the_still() {
        let image = crop(&still(), Area { x: 1, y: 1, width: 2, height: 2 }).unwrap();
        assert_eq!((image.width(), image.height()), (2, 2));
        assert_eq!(image.get_pixel(0, 0).0[0], 5);
        assert_eq!(image.get_pixel(1, 1).0[0], 10);
        // Cut to the still.
        let image = crop(&still(), Area { x: 3, y: -5, width: 10, height: 10 }).unwrap();
        assert_eq!((image.width(), image.height()), (1, 3));
        assert!(crop(&still(), Area { x: 9, y: 0, width: 2, height: 2 }).is_none());
    }

    #[test]
    fn windows_move_onto_their_monitor() {
        let frame = Area { x: 90, y: 40, width: 20, height: 20 };
        assert_eq!(frame.on_monitor(100, 50, 4, 3), Some(Area { x: 0, y: 0, width: 4, height: 3 }));
        assert_eq!(frame.on_monitor(1000, 0, 100, 100), None);
    }
}
