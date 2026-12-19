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
const RELEASE_AFTER: Duration = Duration::from_secs(60);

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
    /// Serializes creating the window.
    creating: Mutex<()>,
    /// Bumped by every show and hide, so a release timer started by a hide
    /// is cancelled by anything that happens after it.
    generation: AtomicU64,
}

/// Memory study switches (docs/memory-usage.md); not meant to ship.
pub mod study {
    use std::sync::OnceLock;
    use std::time::Duration;

    fn flag(name: &str) -> bool {
        std::env::var_os(name).is_some_and(|value| value == "1")
    }

    /// `AKTAR_STUDY_EAGER_PANEL=1`: create the panel at launch, as before.
    pub fn eager_panel() -> bool {
        static VALUE: OnceLock<bool> = OnceLock::new();
        *VALUE.get_or_init(|| flag("AKTAR_STUDY_EAGER_PANEL"))
    }

    /// `AKTAR_STUDY_PANEL_RELEASE_SECS=<n>`: destroy a hidden panel after n
    /// seconds; 0 keeps it forever.
    pub fn release_after(default: Duration) -> Option<Duration> {
        static VALUE: OnceLock<Option<Duration>> = OnceLock::new();
        *VALUE.get_or_init(|| match std::env::var("AKTAR_STUDY_PANEL_RELEASE_SECS").ok().and_then(|value| value.parse::<u64>().ok()) {
            Some(0) => None,
            Some(seconds) => Some(Duration::from_secs(seconds)),
            None => Some(default),
        })
    }

    /// `AKTAR_STUDY_SUSPEND_HIDDEN=1` (Windows): a hidden panel's WebView2
    /// is made invisible, asked to use little memory and suspended.
    pub fn suspend_hidden() -> bool {
        static VALUE: OnceLock<bool> = OnceLock::new();
        *VALUE.get_or_init(|| flag("AKTAR_STUDY_SUSPEND_HIDDEN"))
    }
}

pub fn create(app: &AppHandle) -> tauri::Result<WebviewWindow> {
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
    if let Some(window) = window(app) {
        reveal(app, &window);
        return;
    }
    let state = app.state::<PanelState>();
    // Already being created: it shows itself when it's ready.
    if state.opening.swap(true, Ordering::SeqCst) {
        return;
    }
    state.generation.fetch_add(1, Ordering::SeqCst);
    // Creating a webview from the main thread (the tray handler, a sync
    // command) deadlocks on Windows, so it's made on the async runtime.
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(error) = create_once(&app) {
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
        tokio::time::sleep(FIRST_SHOW_TIMEOUT).await;
        // The page never reported its height: show it anyway.
        if app.state::<PanelState>().opening.load(Ordering::SeqCst) {
            if let Some(window) = window(&app) {
                reveal(&app, &window);
            }
        }
    });
}

/// Creates the panel unless it's there already (at launch with
/// `study::eager_panel`, or by a show racing this one).
pub fn create_once(app: &AppHandle) -> tauri::Result<()> {
    let state = app.state::<PanelState>();
    let _creating = state.creating.lock().unwrap();
    if window(app).is_none() {
        create(app)?;
    }
    Ok(())
}

fn reveal(app: &AppHandle, window: &WebviewWindow) {
    let state = app.state::<PanelState>();
    state.opening.store(false, Ordering::SeqCst);
    state.generation.fetch_add(1, Ordering::SeqCst);
    if study::suspend_hidden() {
        set_suspended(window, false);
    }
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
    if study::suspend_hidden() {
        set_suspended(&window, true);
    }
    let generation = state.generation.fetch_add(1, Ordering::SeqCst) + 1;
    let Some(delay) = study::release_after(RELEASE_AFTER) else { return };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(delay).await;
        let state = app.state::<PanelState>();
        let _creating = state.creating.lock().unwrap();
        if state.generation.load(Ordering::SeqCst) != generation || state.showing_dialog.load(Ordering::SeqCst) {
            return;
        }
        if let Some(window) = app.get_webview_window(LABEL) {
            if !window.is_visible().unwrap_or(false) {
                let _ = window.destroy();
            }
        }
    });
}

/// WebView2 keeps a hidden window's page running at full size unless told
/// otherwise; this marks it invisible, lowers its memory target and
/// suspends its script timers (and undoes all three).
#[cfg(windows)]
fn set_suspended(window: &WebviewWindow, suspended: bool) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2_19, ICoreWebView2_3, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
    };
    use windows_core::Interface;
    let _ = window.with_webview(move |webview| unsafe {
        let controller = webview.controller();
        let _ = controller.SetIsVisible(!suspended);
        let Ok(core) = controller.CoreWebView2() else { return };
        if let Ok(core) = core.cast::<ICoreWebView2_19>() {
            let level = if suspended { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW } else { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL };
            let _ = core.SetMemoryUsageTargetLevel(level);
        }
        if let Ok(core) = core.cast::<ICoreWebView2_3>() {
            if suspended {
                let handler = webview2_com::TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(())));
                let _ = core.TrySuspend(&handler);
            } else {
                let _ = core.Resume();
            }
        }
    });
}

#[cfg(not(windows))]
fn set_suspended(_window: &WebviewWindow, _suspended: bool) {}

pub fn set_showing_dialog(app: &AppHandle, showing: bool) {
    app.state::<PanelState>().showing_dialog.store(showing, Ordering::SeqCst);
}

/// The panel sizes itself to its content; the frontend reports the height.
pub fn set_height(app: &AppHandle, height: f64) {
    let Some(window) = window(app) else { return };
    let height = height.clamp(120.0, 720.0);
    *app.state::<PanelState>().height.lock().unwrap() = Some(height);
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
