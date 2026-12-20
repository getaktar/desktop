//! The tray popup: a borderless, always-on-top window that opens next to the
//! notification area icon, like the Mac app's menu bar panel.
//!
//! It closes when the user clicks somewhere else, but not when that click
//! starts a drag: dragging a file in from File Explorer first activates
//! Explorer, and closing the panel then would pull the drop target away
//! before the file arrives.
//!
//! The window (and with it a whole WebView2 or WebKit process tree) only
//! exists while it's needed: it's created the first time the panel is
//! shown, and destroyed once it has been hidden for a while (see
//! docs/memory-usage.md). Everything that shows the panel goes through
//! `show`, which creates it when it's missing; its page reads whatever is
//! waiting for it (names, passwords, Share Once) when it loads.
//!
//! Two things make it there before it's asked for: pointing at the tray
//! icon on Windows (`prepare`, from the icon's Enter and Move events), and
//! Settings > General > Keep the Panel Ready, which makes it at launch and
//! never releases it.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use tauri::{
    AppHandle, LogicalSize, Manager, PhysicalPosition, PhysicalSize, Rect, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder, WindowEvent,
};

use crate::core::events;

pub const LABEL: &str = "panel";
const WIDTH: f64 = 340.0;
const MARGIN: f64 = 12.0;
const DEFAULT_HEIGHT: f64 = 420.0;
/// A new panel is shown once its page has reported its height (so it
/// doesn't flash empty at the default size), or after this at the latest.
const FIRST_SHOW_TIMEOUT: Duration = Duration::from_millis(1500);
/// How long a hidden panel is kept before its window is destroyed. Opening
/// it again within this time is instant; after it, the window is created
/// again (a few hundred milliseconds).
const RELEASE_AFTER: Duration = Duration::from_secs(5 * 60);

/// A popup by the tray icon that closes when the user clicks elsewhere, on
/// Windows. Linux tray icons don't report clicks or where they are (the
/// icon always opens its menu), and Wayland doesn't let an app place its
/// windows, so there the panel is a small window of its own, with a title
/// bar, placed by the desktop and left open until it's closed: a file can
/// be dragged onto it from the file manager without it disappearing.
const FLOATING: bool = !cfg!(target_os = "linux");

#[derive(Default)]
pub struct PanelState {
    /// Where the tray icon was when it was last clicked, in physical pixels.
    tray_rect: Mutex<Option<(PhysicalPosition<f64>, PhysicalSize<f64>)>>,
    watching: AtomicBool,
    /// Set while the panel shows a dialog of its own (the Browse file
    /// picker), which takes focus without meaning "close the panel".
    showing_dialog: AtomicBool,
    /// The content height the page last reported, in logical pixels. The
    /// window is placed from this and the target monitor's scale, not from
    /// its current physical size, which belongs to the monitor it was on.
    height: Mutex<Option<f64>>,
    /// Set while a new panel window's page is loading, until it's shown.
    opening: AtomicBool,
    /// Set once the window's page has painted and reported its height;
    /// cleared when a new window is made.
    ready: AtomicBool,
    /// Set while `prepare` makes the window, so pointer moves over the tray
    /// icon don't start it again.
    preparing: AtomicBool,
    /// Serializes creating the window.
    creating: Mutex<()>,
    /// Bumped by every show and hide, so a release timer started by a hide
    /// is cancelled by anything that happens after it.
    generation: AtomicU64,
}

/// `focused`: whether it may take the keyboard when it's made. One made
/// ahead of time (the pointer on the tray icon, Keep the Panel Ready turned
/// on in Settings) mustn't take it from the window in front; `reveal`
/// focuses it when it's shown. One made to be shown takes it right away,
/// which also lets WebView2 present its first frame sooner.
pub fn create(app: &AppHandle, focused: bool) -> tauri::Result<WebviewWindow> {
    app.state::<PanelState>().ready.store(false, Ordering::SeqCst);
    let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("index.html#/panel".into()))
        .title("Aktar")
        .inner_size(WIDTH, DEFAULT_HEIGHT)
        .background_color(crate::windows::background_color())
        .decorations(!FLOATING)
        .resizable(false)
        .maximizable(false)
        .minimizable(!FLOATING)
        .skip_taskbar(FLOATING)
        .always_on_top(FLOATING)
        // Windows 11 rounds the corners of an undecorated window that has
        // a shadow, so the panel looks like the system flyouts.
        .shadow(FLOATING)
        .visible(false)
        .focused(focused)
        .build()?;
    #[cfg(windows)]
    if let Ok(hwnd) = window.hwnd() {
        crate::system::make_tool_window(hwnd.0);
    }

    let handle = app.clone();
    window.on_window_event(move |event| {
        match event {
            WindowEvent::Focused(false) if FLOATING => watch_outside_clicks(&handle, true),
            WindowEvent::ThemeChanged(_) => crate::tray::refresh_icon(&handle),
            // Moved onto a monitor with a different scale: Windows resizes
            // the window, so it needs placing again from its new size.
            WindowEvent::ScaleFactorChanged { .. } if FLOATING => {
                if let Some(panel) = handle.get_webview_window(LABEL) {
                    if panel.is_visible().unwrap_or(false) {
                        place(&handle, &panel);
                    }
                }
            }
            // Alt+F4 hides the panel (destroyed later, see `hide`).
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                hide(&handle);
            }
            _ => {}
        }
    });
    Ok(window)
}

fn window(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window(LABEL)
}

pub fn remember_tray_rect(app: &AppHandle, rect: Rect) {
    let scale = window(app)
        .and_then(|window| window.scale_factor().ok())
        .or_else(|| app.primary_monitor().ok().flatten().map(|monitor| monitor.scale_factor()))
        .unwrap_or(1.0);
    let position = rect.position.to_physical::<f64>(scale);
    let size = rect.size.to_physical::<f64>(scale);
    *app.state::<PanelState>().tray_rect.lock().unwrap() = Some((position, size));
}

pub fn toggle(app: &AppHandle) {
    match window(app) {
        Some(window) if window.is_visible().unwrap_or(false) => hide(app),
        _ => show(app),
    }
}

pub fn show(app: &AppHandle) {
    let state = app.state::<PanelState>();
    if let Some(window) = window(app) {
        if state.ready.load(Ordering::SeqCst) || window.is_visible().unwrap_or(false) {
            reveal(app, &window);
            return;
        }
        // Made (by `prepare`, or a show a moment ago: the second click of a
        // double-click) but its page isn't there yet: it shows itself once
        // it is.
        if !state.opening.swap(true, Ordering::SeqCst) {
            state.generation.fetch_add(1, Ordering::SeqCst);
            let app = app.clone();
            tauri::async_runtime::spawn(async move { reveal_late(&app).await });
        }
        return;
    }
    // Already being created: it shows itself when it's ready.
    if state.opening.swap(true, Ordering::SeqCst) {
        return;
    }
    state.generation.fetch_add(1, Ordering::SeqCst);
    // Creating a webview from the main thread (the tray handler, a sync
    // command) deadlocks on Windows, so it's made on the async runtime.
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(error) = create_once(&app, true) {
            log::error!("Could not open the panel: {error}");
            app.state::<PanelState>().opening.store(false, Ordering::SeqCst);
            return;
        }
        // Hidden before it was even there (another window opened): it's
        // released like any hidden panel.
        if !app.state::<PanelState>().opening.load(Ordering::SeqCst) {
            if window(&app).is_some_and(|window| !window.is_visible().unwrap_or(false)) {
                hide(&app);
            }
            return;
        }
        // Its page was quicker than this task (a `prepare` made the window).
        if app.state::<PanelState>().ready.load(Ordering::SeqCst) {
            if let Some(window) = window(&app) {
                reveal(&app, &window);
            }
            return;
        }
        reveal_late(&app).await;
    });
}

/// A panel whose page never reported its height is shown anyway.
async fn reveal_late(app: &AppHandle) {
    tokio::time::sleep(FIRST_SHOW_TIMEOUT).await;
    if app.state::<PanelState>().opening.load(Ordering::SeqCst) {
        if let Some(window) = window(app) {
            reveal(app, &window);
        }
    }
}

/// Makes the panel, hidden, when it isn't there, so showing it soon after
/// is instant: when the pointer is over the tray icon (Windows), at launch
/// and when Keep the Panel Ready is turned on. Unless that setting is on,
/// a panel nobody opens is released like a hidden one.
pub fn prepare(app: &AppHandle) {
    let state = app.state::<PanelState>();
    if state.opening.load(Ordering::SeqCst) || window(app).is_some() || state.preparing.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let made = create_once(&app, false);
        let state = app.state::<PanelState>();
        state.preparing.store(false, Ordering::SeqCst);
        if let Err(error) = made {
            log::error!("Could not make the panel: {error}");
            return;
        }
        // Not asked for while it was being made.
        if !state.opening.load(Ordering::SeqCst) && window(&app).is_some_and(|window| !window.is_visible().unwrap_or(false)) {
            release_later(&app);
        }
    });
}

/// Whether Settings > General > Keep the Panel Ready is on.
fn keep_ready(app: &AppHandle) -> bool {
    crate::core::core(app).settings.get().keep_panel_ready
}

/// Keep the Panel Ready was switched: on makes the panel now (hidden), off
/// lets a hidden one go after the usual delay.
pub fn keep_ready_changed(app: &AppHandle) {
    if keep_ready(app) {
        prepare(app);
    } else if window(app).is_some_and(|window| !window.is_visible().unwrap_or(false)) && !app.state::<PanelState>().opening.load(Ordering::SeqCst) {
        release_later(app);
    }
}

/// Creates the panel unless it's there already (a show racing this one).
fn create_once(app: &AppHandle, focused: bool) -> tauri::Result<()> {
    let state = app.state::<PanelState>();
    let _creating = state.creating.lock().unwrap();
    if window(app).is_none() {
        create(app, focused)?;
    }
    Ok(())
}

fn reveal(app: &AppHandle, window: &WebviewWindow) {
    let state = app.state::<PanelState>();
    state.opening.store(false, Ordering::SeqCst);
    state.generation.fetch_add(1, Ordering::SeqCst);
    if FLOATING {
        place(app, window);
    }
    let _ = window.show();
    let _ = window.unminimize();
    let _ = window.set_focus();
    crate::core::core(app).notify(events::PANEL_SHOWN);
    crate::tray::refresh_icon(app);

    // Windows doesn't always hand focus to a window of a process that isn't
    // in the foreground (a second launch from the Start menu, a link). A
    // panel that never had focus never loses it either, so watch for the
    // next click outside it right away.
    if !FLOATING {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        if let Some(panel) = app.get_webview_window(LABEL) {
            if panel.is_visible().unwrap_or(false) && !panel.is_focused().unwrap_or(false) {
                watch_outside_clicks(&app, false);
            }
        }
    });
}

pub fn hide(app: &AppHandle) {
    let state = app.state::<PanelState>();
    // A panel still loading stays hidden.
    state.opening.store(false, Ordering::SeqCst);
    let Some(window) = window(app) else { return };
    let _ = window.hide();
    release_later(app);
}

/// Destroys the hidden panel after `RELEASE_AFTER`, unless it's shown or
/// hidden again before then, or Keep the Panel Ready is on by then.
fn release_later(app: &AppHandle) {
    let state = app.state::<PanelState>();
    let generation = state.generation.fetch_add(1, Ordering::SeqCst) + 1;
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(RELEASE_AFTER).await;
            let state = app.state::<PanelState>();
            if state.generation.load(Ordering::SeqCst) != generation {
                return;
            }
            // The panel's file picker is still open: try again later, so
            // the memory still comes back once it's closed.
            if state.showing_dialog.load(Ordering::SeqCst) {
                continue;
            }
            let _creating = state.creating.lock().unwrap();
            if state.generation.load(Ordering::SeqCst) != generation || keep_ready(&app) {
                return;
            }
            if let Some(window) = app.get_webview_window(LABEL) {
                if !window.is_visible().unwrap_or(false) {
                    let _ = window.destroy();
                }
            }
            return;
        }
    });
}

pub fn set_showing_dialog(app: &AppHandle, showing: bool) {
    app.state::<PanelState>().showing_dialog.store(showing, Ordering::SeqCst);
}

/// The panel sizes itself to its content; the frontend reports the height.
pub fn set_height(app: &AppHandle, height: f64) {
    let Some(window) = window(app) else { return };
    let height = height.clamp(120.0, 720.0);
    *app.state::<PanelState>().height.lock().unwrap() = Some(height);
    app.state::<PanelState>().ready.store(true, Ordering::SeqCst);
    let _ = window.set_size(LogicalSize::new(WIDTH, height));
    // A new panel's first report: its page is there, so it can show.
    if app.state::<PanelState>().opening.load(Ordering::SeqCst) {
        reveal(app, &window);
    } else if FLOATING && window.is_visible().unwrap_or(false) {
        place(app, &window);
    }
}

/// Above the tray icon when the taskbar is at the bottom (below it when
/// it's at the top), kept inside the monitor's work area.
fn place(app: &AppHandle, window: &WebviewWindow) {
    let tray = *app.state::<PanelState>().tray_rect.lock().unwrap();
    let logical_height = app.state::<PanelState>().height.lock().unwrap().unwrap_or(DEFAULT_HEIGHT);

    let monitor = match tray {
        Some((position, size)) => app
            .monitor_from_point(position.x + size.width / 2.0, position.y + size.height / 2.0)
            .ok()
            .flatten(),
        None => None,
    }
    .or_else(|| app.primary_monitor().ok().flatten());
    let Some(monitor) = monitor else { return };
    // Sized for the monitor it's going to, which may not be the one it's on.
    let scale = monitor.scale_factor();
    let (width, height, margin) = (WIDTH * scale, logical_height * scale, MARGIN * scale);
    let area = monitor.work_area();
    let (left, top) = (f64::from(area.position.x), f64::from(area.position.y));
    let (right, bottom) = (left + f64::from(area.size.width), top + f64::from(area.size.height));

    let (anchor_x, taskbar_at_top) = match tray {
        Some((position, size)) => {
            let center_y = position.y + size.height / 2.0;
            (position.x + size.width / 2.0, center_y < (top + bottom) / 2.0)
        }
        None => (right, false),
    };
    let x = (anchor_x - width / 2.0).clamp(left + margin, (right - width - margin).max(left + margin));
    let y = if taskbar_at_top { top + margin } else { (bottom - height - margin).max(top) };
    let _ = window.set_position(PhysicalPosition::new(x.round() as i32, y.round() as i32));
}

fn cursor_over(rect: Option<(PhysicalPosition<f64>, PhysicalSize<f64>)>, cursor: PhysicalPosition<f64>) -> bool {
    rect.is_some_and(|(position, size)| {
        cursor.x >= position.x
            && cursor.x <= position.x + size.width
            && cursor.y >= position.y
            && cursor.y <= position.y + size.height
    })
}

fn panel_rect(window: &WebviewWindow) -> Option<(PhysicalPosition<f64>, PhysicalSize<f64>)> {
    let position = window.outer_position().ok()?;
    let size = window.outer_size().ok()?;
    Some((
        PhysicalPosition::new(f64::from(position.x), f64::from(position.y)),
        PhysicalSize::new(f64::from(size.width), f64::from(size.height)),
    ))
}

/// Runs after the panel loses focus. A plain click elsewhere closes it; a
/// click that turns into a drag keeps it open (and keeps watching, so the
/// next plain click outside still closes it); a click on the tray icon is
/// left to the tray handler, which toggles the panel itself.
///
/// `lost_focus` is false when the panel never got focus to begin with; then
/// only a click made from now on counts.
fn watch_outside_clicks(app: &AppHandle, lost_focus: bool) {
    let state = app.state::<PanelState>();
    if state.watching.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut first = lost_focus;
        loop {
            let Some(window) = window(&app) else { break };
            if !window.is_visible().unwrap_or(false) || window.is_focused().unwrap_or(false) {
                break;
            }
            if app.state::<PanelState>().showing_dialog.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
            // Focus left because of a click (or Alt+Tab); anything later
            // needs a new mouse press to count.
            if first || mouse_button_down() {
                first = false;
                tokio::time::sleep(Duration::from_millis(250)).await;
                let cursor = app.cursor_position().unwrap_or_default();
                let tray = *app.state::<PanelState>().tray_rect.lock().unwrap();
                let over_panel = cursor_over(panel_rect(&window), cursor);
                if cursor_over(tray, cursor) {
                    wait_for_release().await;
                } else if mouse_button_down() {
                    // A drag, maybe headed for the drop zone.
                    wait_for_release().await;
                } else if !over_panel {
                    hide(&app);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
        app.state::<PanelState>().watching.store(false, Ordering::SeqCst);
    });
}

async fn wait_for_release() {
    while mouse_button_down() {
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

#[cfg(windows)]
fn mouse_button_down() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
    // The high bit is set while the button is held.
    let pressed = |key: u16| unsafe { GetAsyncKeyState(i32::from(key)) } as u16 & 0x8000 != 0;
    pressed(VK_LBUTTON) || pressed(VK_RBUTTON)
}

#[cfg(not(windows))]
fn mouse_button_down() -> bool {
    false
}
