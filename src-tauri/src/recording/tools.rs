//! What's drawn into a recording (the Mac repo's docs/recording-tools.md,
//! part 2): the webcam bubble (src/windows/capture/RecordingWebcam.tsx)
//! and an effects window over the recorded area for clicks, the cursor
//! highlight and keystrokes (RecordingEffects.tsx). Unlike the control bar
//! and the border, these windows are left in the recording.
//!
//! Clicks, the pointer and keys come from a low-level hook on Windows
//! (`input_windows`) and XInput2 raw events on X11 (`input_linux`); Wayland
//! has no global input, so those three aren't offered there. Keys are only
//! listened to while a recording runs, after the user turned them on, and
//! nothing is kept: each press goes to the effects window as its label.

use std::sync::mpsc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

use super::keys::{self, Key, Modifiers};
use super::{Corner, KeystrokeMode, RecordingSettings, Target, WebcamShape, WebcamSize};
use crate::captures::overlay::Area;
use crate::core::SharedCore;

pub const WEBCAM: &str = "recording-webcam";
pub const EFFECTS: &str = "recording-effects";
/// The effects window's event: an `Effect`.
pub const INPUT_EVENT: &str = "recording-input";
/// The bubble's distance from the area's edges, in logical pixels.
const MARGIN: f64 = 16.0;

/// What one recording shows, read when it starts.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Tools {
    /// The camera's name (as Settings lists it); none is off.
    pub webcam: Option<String>,
    pub size: WebcamSize,
    pub shape: WebcamShape,
    pub corner: Corner,
    pub clicks: bool,
    pub cursor: bool,
    pub keys: Option<KeystrokeMode>,
}

/// The local API's `webcam`, `clicks` and `keys`; none follows Settings.
#[derive(Debug, Clone, Copy, Default)]
pub struct Overrides {
    pub webcam: Option<bool>,
    pub clicks: Option<bool>,
    pub keys: Option<bool>,
}

impl Tools {
    /// From Settings, the API's overrides and what the platform can do.
    /// Keys need the user to have turned them on once (on Windows, after
    /// Aktar's explanation): the API can't turn them on by itself.
    pub fn new(settings: &RecordingSettings, overrides: Overrides, input_events: bool) -> Self {
        let webcam = match overrides.webcam {
            Some(false) => None,
            Some(true) => settings.webcam.clone().or_else(first_camera),
            None => settings.webcam.clone(),
        };
        let keys_allowed = settings.show_keystrokes || (settings.keystrokes_explained || !cfg!(windows)) && overrides.keys == Some(true);
        let keys_on = overrides.keys.unwrap_or(settings.show_keystrokes) && keys_allowed && input_events;
        Self {
            webcam,
            size: settings.webcam_size,
            shape: settings.webcam_shape,
            corner: settings.webcam_corner,
            clicks: overrides.clicks.unwrap_or(settings.show_clicks) && input_events,
            cursor: settings.highlight_cursor && input_events,
            keys: keys_on.then_some(settings.keystrokes),
        }
    }

    pub fn any_input(&self) -> bool {
        self.clicks || self.cursor || self.keys.is_some()
    }
}

/// The first camera, for the local API's `webcam: true` with none picked.
fn first_camera() -> Option<String> {
    cameras().into_iter().next()
}

/// The cameras' names, as Settings lists them.
pub fn cameras() -> Vec<String> {
    #[cfg(windows)]
    return super::input_windows::cameras();
    #[cfg(target_os = "linux")]
    return super::input_linux::cameras();
    #[cfg(not(any(windows, target_os = "linux")))]
    Vec::new()
}

/// Where the bubble goes (physical pixels), and whether it's in the
/// recorded `frame`: in its corner when the frame is at least three times
/// the bubble each way, else outside it next to that corner, kept on the
/// monitor.
pub fn webcam_place(frame: Area, monitor: Area, side: i32, margin: i32, corner: Corner) -> ((i32, i32), bool) {
    let inside = frame.width >= 3 * side && frame.height >= 3 * side;
    let left = matches!(corner, Corner::BottomLeft | Corner::TopLeft);
    let top = matches!(corner, Corner::TopLeft | Corner::TopRight);
    let (x, y) = if inside {
        (
            if left { frame.x + margin } else { frame.x + frame.width - margin - side },
            if top { frame.y + margin } else { frame.y + frame.height - margin - side },
        )
    } else {
        (
            if left { frame.x - margin - side } else { frame.x + frame.width + margin },
            if top { frame.y } else { frame.y + frame.height - side },
        )
    };
    let clamp = |value: i32, low: i32, length: i32| value.clamp(low, (low + length - side).max(low));
    ((clamp(x, monitor.x, monitor.width), clamp(y, monitor.y, monitor.height)), inside)
}

/// The corner nearest to where the bubble was dragged (its center).
pub fn nearest_corner(center: (i32, i32), frame: Area) -> Corner {
    let left = center.0 < frame.x + frame.width / 2;
    let top = center.1 < frame.y + frame.height / 2;
    match (left, top) {
        (true, true) => Corner::TopLeft,
        (false, true) => Corner::TopRight,
        (true, false) => Corner::BottomLeft,
        (false, false) => Corner::BottomRight,
    }
}

/// What the effects window draws, in its own logical pixels.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Effect {
    Click { x: f64, y: f64, right: bool },
    Move { x: f64, y: f64 },
    Key { text: String, typed: bool },
}

/// From a platform's hook: screen positions in physical pixels.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
pub enum Input {
    Down { x: i32, y: i32, right: bool },
    Move { x: i32, y: i32 },
    Key { modifiers: Modifiers, key: Key },
}

/// The windows and the hook of the recording running.
struct Running {
    frame: Area,
    /// Dropping it stops the hook.
    _hook: Option<Box<dyn Send>>,
}

static RUNNING: Mutex<Option<Running>> = Mutex::new(None);

/// Opens the bubble and the effects window, and starts listening, for a
/// recording of `target`.
pub fn show(core: &SharedCore, target: &Target, tools: &Tools) {
    close_now(&core.app);
    let Some(monitor) = target.monitor() else {
        // Wayland: the portal picked what's recorded; the bubble goes where
        // the compositor puts it.
        if let Some(camera) = &tools.webcam {
            open_webcam(&core.app, camera, tools, None, 1.0);
        }
        return;
    };
    let Some(frame) = target.frame() else { return };
    let scale = monitor.scale.max(1.0);
    if let Some(camera) = &tools.webcam {
        let side = (tools.size.pixels() * scale).round() as i32;
        let (place, _) = webcam_place(frame, monitor.frame, side, (MARGIN * scale).round() as i32, tools.corner);
        open_webcam(&core.app, camera, tools, Some(place), scale);
    }
    let mut hook: Option<Box<dyn Send>> = None;
    if tools.any_input() {
        open_effects(&core.app, frame, scale, tools);
        let (sender, receiver) = mpsc::channel::<Input>();
        hook = start_hook(sender, tools.keys.is_some());
        let (app, clicks, cursor, keys) = (core.app.clone(), tools.clicks, tools.cursor, tools.keys);
        std::thread::spawn(move || dispatch(app, receiver, frame, scale, clicks, cursor, keys));
    }
    *RUNNING.lock().unwrap() = Some(Running { frame, _hook: hook });
}

#[cfg(windows)]
fn start_hook(sender: mpsc::Sender<Input>, keys: bool) -> Option<Box<dyn Send>> {
    match super::input_windows::start(sender, keys) {
        Ok(hook) => Some(Box::new(hook)),
        Err(error) => {
            log::warn!("Couldn't listen to the mouse and keys: {error}");
            None
        }
    }
}

#[cfg(target_os = "linux")]
fn start_hook(sender: mpsc::Sender<Input>, keys: bool) -> Option<Box<dyn Send>> {
    match super::input_linux::start(sender, keys) {
        Ok(hook) => Some(Box::new(hook)),
        Err(error) => {
            log::warn!("Couldn't listen to the mouse and keys: {error}");
            None
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn start_hook(_sender: mpsc::Sender<Input>, _keys: bool) -> Option<Box<dyn Send>> {
    None
}

/// Turns the hook's input into effects for the window: positions made
/// relative to the area, the pointer throttled to 60 a second, nothing
/// while paused. Ends when the hook stops.
fn dispatch(app: AppHandle, receiver: mpsc::Receiver<Input>, frame: Area, scale: f64, clicks: bool, cursor: bool, keys: Option<KeystrokeMode>) {
    let mut last_move = Instant::now() - Duration::from_secs(1);
    let relative = |x: i32, y: i32| (f64::from(x - frame.x) / scale, f64::from(y - frame.y) / scale);
    while let Ok(input) = receiver.recv() {
        if super::session::current().is_none_or(|session| session.state() != super::session::State::Recording) {
            continue;
        }
        let effect = match input {
            Input::Down { x, y, right } if clicks => {
                let (x, y) = relative(x, y);
                Effect::Click { x, y, right }
            }
            Input::Move { x, y } if cursor => {
                if last_move.elapsed() < Duration::from_millis(16) {
                    continue;
                }
                last_move = Instant::now();
                let (x, y) = relative(x, y);
                Effect::Move { x, y }
            }
            Input::Key { modifiers, key } => match keys.and_then(|mode| keys::label(modifiers, key, mode)) {
                Some(label) => Effect::Key { text: label.text, typed: label.typed },
                None => continue,
            },
            _ => continue,
        };
        let _ = app.emit_to(EFFECTS, INPUT_EVENT, effect);
    }
}

fn open_webcam(app: &AppHandle, camera: &str, tools: &Tools, place: Option<(i32, i32)>, scale: f64) {
    let side = tools.size.pixels();
    let shape = match tools.shape {
        WebcamShape::Round => "round",
        WebcamShape::RoundedSquare => "square",
    };
    let route = format!("index.html#/recording-webcam?camera={}&shape={shape}", crate::captures::ui::query_value(camera));
    let built = WebviewWindowBuilder::new(app, WEBCAM, WebviewUrl::App(route.into()))
        .title("Aktar")
        .inner_size(side, side)
        .min_inner_size(side, side)
        .max_inner_size(side, side)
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
        .background_color(tauri::window::Color(0, 0, 0, 0))
        // The bubble's page may use the camera without asking: WebView2's
        // own prompt wouldn't fit in it, and WebKitGTK has none.
        .on_permission_request(|_, kind| match kind {
            tauri::webview::PermissionKind::Camera => tauri::webview::PermissionResponse::Allow,
            _ => tauri::webview::PermissionResponse::Default,
        })
        .build();
    match built {
        Ok(window) => {
            if let Some((x, y)) = place {
                let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
                let pixels = (side * scale).round() as u32;
                let _ = window.set_size(tauri::PhysicalSize::new(pixels, pixels));
            }
            allow_camera(&window);
            let _ = window.show();
        }
        Err(error) => log::error!("Could not open the webcam bubble: {error}"),
    }
}

/// WebKitGTK has media streams off: on for the bubble.
fn allow_camera(window: &tauri::WebviewWindow) {
    #[cfg(target_os = "linux")]
    super::input_linux::allow_camera(window);
    #[cfg(not(target_os = "linux"))]
    let _ = window;
}

fn open_effects(app: &AppHandle, frame: Area, scale: f64, tools: &Tools) {
    let mut route = String::from("index.html#/recording-effects?");
    route.push_str(&format!("clicks={}&cursor={}&keys={}", u8::from(tools.clicks), u8::from(tools.cursor), u8::from(tools.keys.is_some())));
    let (width, height) = (f64::from(frame.width) / scale, f64::from(frame.height) / scale);
    let built = WebviewWindowBuilder::new(app, EFFECTS, WebviewUrl::App(route.into()))
        .title("Aktar")
        .inner_size(width, height)
        .min_inner_size(width, height)
        .max_inner_size(width, height)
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
        // It's in the recording: shown once its page is there, so the video
        // never gets a frame of an empty (white) window.
        .background_color(tauri::window::Color(0, 0, 0, 0))
        .on_page_load(|window, payload| {
            if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                let _ = window.show();
                // After show, as the border (GTK has no window before).
                let _ = window.set_ignore_cursor_events(true);
            }
        })
        .build();
    match built {
        Ok(window) => {
            let _ = window.set_position(tauri::PhysicalPosition::new(frame.x, frame.y));
            let _ = window.set_size(tauri::PhysicalSize::new(frame.width as u32, frame.height as u32));
        }
        Err(error) => log::error!("Could not open the recording effects: {error}"),
    }
}

/// The bubble was dragged: its nearest corner is kept for next time.
pub fn webcam_moved(core: &SharedCore) {
    let Some(window) = core.app.get_webview_window(WEBCAM) else { return };
    let Some(frame) = RUNNING.lock().unwrap().as_ref().map(|running| running.frame) else { return };
    let (Ok(position), Ok(size)) = (window.outer_position(), window.outer_size()) else { return };
    let center = (position.x + size.width as i32 / 2, position.y + size.height as i32 / 2);
    let corner = nearest_corner(center, frame);
    core.settings.update(|settings| settings.recording.webcam_corner = corner);
}

fn close_now(app: &AppHandle) {
    RUNNING.lock().unwrap().take();
    for label in [WEBCAM, EFFECTS] {
        if let Some(window) = app.get_webview_window(label) {
            let _ = window.destroy();
        }
    }
}

/// Closes the bubble and the effects window, and stops listening.
pub fn close(app: &AppHandle) {
    RUNNING.lock().unwrap().take();
    let app = app.clone();
    tauri::async_runtime::spawn(async move { close_now(&app) });
}

pub mod commands {
    use tauri::State;

    use crate::core::SharedCore;

    #[tauri::command]
    pub fn recording_webcam_moved(core: State<'_, SharedCore>) {
        super::webcam_moved(&core);
    }

    /// The cameras for Settings and the overlay's Options.
    #[tauri::command]
    pub async fn recording_cameras() -> Vec<String> {
        tauri::async_runtime::spawn_blocking(super::cameras).await.unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONITOR: Area = Area { x: 0, y: 0, width: 1920, height: 1080 };

    #[test]
    fn the_bubble_sits_in_its_corner() {
        let frame = Area { x: 100, y: 100, width: 1000, height: 800 };
        assert_eq!(webcam_place(frame, MONITOR, 240, 16, Corner::BottomLeft), ((116, 644), true));
        assert_eq!(webcam_place(frame, MONITOR, 240, 16, Corner::TopRight), ((844, 116), true));
        assert_eq!(webcam_place(frame, MONITOR, 240, 16, Corner::BottomRight), ((844, 644), true));
    }

    #[test]
    fn a_small_area_puts_the_bubble_outside() {
        let frame = Area { x: 600, y: 300, width: 500, height: 400 };
        let ((x, y), inside) = webcam_place(frame, MONITOR, 240, 16, Corner::BottomLeft);
        assert!(!inside);
        assert_eq!((x, y), (344, 460));
        // Kept on the monitor.
        let edge = Area { x: 0, y: 0, width: 500, height: 400 };
        assert_eq!(webcam_place(edge, MONITOR, 240, 16, Corner::BottomLeft).0, (0, 160));
    }

    #[test]
    fn the_nearest_corner_is_kept() {
        let frame = Area { x: 0, y: 0, width: 1000, height: 800 };
        assert_eq!(nearest_corner((100, 700), frame), Corner::BottomLeft);
        assert_eq!(nearest_corner((900, 100), frame), Corner::TopRight);
        assert_eq!(nearest_corner((100, 100), frame), Corner::TopLeft);
        assert_eq!(nearest_corner((900, 700), frame), Corner::BottomRight);
    }

    #[test]
    fn keys_need_the_user_to_turn_them_on() {
        let settings = RecordingSettings::default();
        // The API alone can't turn keys on before the user did, on Windows.
        let tools = Tools::new(&settings, Overrides { keys: Some(true), ..Overrides::default() }, true);
        assert_eq!(tools.keys.is_some(), !cfg!(windows));
        let on = RecordingSettings { show_keystrokes: true, show_clicks: true, ..RecordingSettings::default() };
        let tools = Tools::new(&on, Overrides::default(), true);
        assert_eq!(tools.keys, Some(KeystrokeMode::Shortcuts));
        assert!(tools.clicks && !tools.cursor);
        // The API can turn them off; Wayland has none.
        assert!(Tools::new(&on, Overrides { keys: Some(false), clicks: Some(false), ..Overrides::default() }, true).keys.is_none());
        let wayland = Tools::new(&on, Overrides::default(), false);
        assert!(!wayland.any_input());
    }
}
