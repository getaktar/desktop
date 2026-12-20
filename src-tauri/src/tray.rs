//! The notification area icon. A left click opens the upload panel; a right
//! click shows the usual Windows tray menu.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Wry};

use crate::windows::AppWindow;
use crate::{panel, system, t};

const TRAY_ID: &str = "main";

/// Monochrome glyphs like the system's own tray icons: a dark one for the
/// light taskbar and a white one for the dark taskbar.
const ICON_FOR_LIGHT_TASKBAR: &[u8] = include_bytes!("../icons/tray-light-taskbar.png");
const ICON_FOR_DARK_TASKBAR: &[u8] = include_bytes!("../icons/tray-dark-taskbar.png");

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(current_icon()?)
        .tooltip("Aktar")
        .menu(&menu(app)?)
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| match event {
            TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, rect, .. } => {
                panel::remember_tray_rect(tray.app_handle(), rect);
                // A double-click arrives as two clicks; the second one must
                // not close the panel the first one just opened.
                if is_second_click() {
                    panel::show(tray.app_handle());
                } else {
                    panel::toggle(tray.app_handle());
                }
            }
            TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } => panel::show(tray.app_handle()),
            // The pointer resting on the icon usually comes before a click:
            // the panel gets made then (hidden), so the click shows it at
            // once (docs/memory-usage.md). Linux tray icons don't report this.
            TrayIconEvent::Enter { rect, .. } | TrayIconEvent::Move { rect, .. } => {
                panel::remember_tray_rect(tray.app_handle(), rect);
                panel::prepare(tray.app_handle());
            }
            _ => {}
        })
        .on_menu_event(|app, event| handle_menu(app, event.id().as_ref()))
        .build(app)?;
    Ok(())
}

/// Removed before an update's installer takes over, which ends the process
/// without the usual cleanup and would leave a dead icon behind until the
/// pointer passes over it.
pub fn remove(app: &AppHandle) {
    let _ = app.remove_tray_by_id(TRAY_ID);
}

fn is_second_click() -> bool {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap();
    let limit = Duration::from_millis(system::double_click_millis());
    let second = last.is_some_and(|previous| previous.elapsed() < limit);
    // A third click starts a new pair.
    *last = if second { None } else { Some(Instant::now()) };
    second
}

/// While a recording runs (the Mac repo's docs/screen-recording.md): its
/// time, Stop, Pause or Resume, Restart and Cancel at the top of the menu.
/// The time item is kept to be updated every half second.
static RECORDING_TIME: Mutex<Option<MenuItem<Wry>>> = Mutex::new(None);

fn recording_items(app: &AppHandle, menu: &Menu<Wry>, status: &crate::recording::session::Status) -> tauri::Result<()> {
    use crate::recording::session::State;
    let time = MenuItem::with_id(app, "recording-time", recording_title(status), false, None::<&str>)?;
    menu.append(&time)?;
    *RECORDING_TIME.lock().unwrap() = Some(time);
    let running = matches!(status.state, State::Recording | State::Paused);
    menu.append(&MenuItem::with_id(app, "recording:stop", t!("Stop Recording"), running, None::<&str>)?)?;
    let pause = if status.state == State::Paused { t!("Resume") } else { t!("Pause") };
    menu.append(&MenuItem::with_id(app, "recording:pause", pause, running, None::<&str>)?)?;
    menu.append(&MenuItem::with_id(app, "recording:restart", t!("Restart"), running, None::<&str>)?)?;
    menu.append(&MenuItem::with_id(app, "recording:cancel", t!("Cancel Recording"), running, None::<&str>)?)?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    Ok(())
}

fn recording_title(status: &crate::recording::session::Status) -> String {
    let state = if status.state == crate::recording::session::State::Paused { t!("Paused") } else { t!("Recording") };
    format!("\u{1F534} {state} \u{00B7} {}", status.elapsed)
}

/// A recording started, changed or ended (`None`): the menu (with `menu`,
/// on a state change), the time and the icon's red dot follow. UI thread.
pub fn show_recording(app: &AppHandle, status: Option<&crate::recording::session::Status>, menu: bool) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else { return };
    if menu || status.is_none() {
        *RECORDING_TIME.lock().unwrap() = None;
        refresh_menu(app);
        refresh_icon(app);
    } else if let (Some(status), Some(item)) = (status, RECORDING_TIME.lock().unwrap().as_ref()) {
        let _ = item.set_text(recording_title(status));
    }
    let tooltip = status.map_or_else(|| "Aktar".to_string(), |status| format!("Aktar - {}", recording_title(status)));
    let _ = tray.set_tooltip(Some(tooltip));
}

fn menu(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let menu = Menu::new(app)?;
    if let Some(session) = crate::recording::session::current() {
        recording_items(app, &menu, &session.status())?;
    }
    let record = if crate::recording::session::is_recording() {
        MenuItem::with_id(app, "record", t!("Record Screen…"), false, None::<&str>)?
    } else {
        MenuItem::with_id(app, "record", t!("Record Screen…"), crate::recording::capabilities().available, None::<&str>)?
    };
    menu.append_items(&[
            &MenuItem::with_id(app, "open-panel", t!("Upload"), true, None::<&str>)?,
            &MenuItem::with_id(app, "upload-clipboard", t!("Upload Clipboard"), true, None::<&str>)?,
            &MenuItem::with_id(app, "capture", t!("Capture and Upload"), true, None::<&str>)?,
            &record,
            &scrolling_capture_item(app)?,
            &steps_item(app)?,
            &MenuItem::with_id(app, "copy-text", t!("Copy Text from Screen…"), true, None::<&str>)?,
            &MenuItem::with_id(app, "read-qr", t!("Read QR Code…"), true, None::<&str>)?,
            &MenuItem::with_id(app, "share-once", t!("Share Text Once…"), true, None::<&str>)?,
    ])?;
    let core = crate::core::core(app);
    // Aktar Edge's download limits (docs/aktar-edge.md, E2), once a
    // destination has Edge.
    let has_edge = core.destinations.all().iter().any(|destination| destination.edge.is_some());
    HAD_EDGE.store(has_edge, std::sync::atomic::Ordering::SeqCst);
    if has_edge {
        menu.append(&MenuItem::with_id(app, "edge-limited-upload", t!("Upload with a Download Limit…"), true, None::<&str>)?)?;
    }
    // Recent Captures (docs/capture-editor.md in the Mac repo): the last 20
    // of Aktar's own captures, each with its actions.
    let recent = crate::captures::recent(&core);
    if !recent.is_empty() || core.settings.get().capture_tool == crate::capture_tools::CaptureTool::Aktar {
        menu.append(&recent_captures(app, &recent)?)?;
    }
    // While Capture waits for a tool's edited image (Spectacle, ShareX).
    if let Some(tool) = crate::capture::waiting_for() {
        menu.append(&MenuItem::with_id(app, "capture-stop-waiting", t!("Stop Waiting for {0}", tool.name()), true, None::<&str>)?)?;
    }
    // Once there's a folder to watch: pausing it, or resuming. (A pause on
    // battery power or a metered network ends on its own.)
    let watching = core.watched.engine.store.get();
    if !watching.folders.is_empty() {
        if watching.paused_until.is_active(crate::util::now_millis()) {
            menu.append(&MenuItem::with_id(app, "watch-resume", t!("Resume Watching"), true, None::<&str>)?)?;
        } else {
            menu.append(&Submenu::with_items(
                app,
                t!("Pause Watching"),
                true,
                &[
                    &MenuItem::with_id(app, "watch-pause-hour", t!("For 1 Hour"), true, None::<&str>)?,
                    &MenuItem::with_id(app, "watch-pause-tomorrow", t!("Until Tomorrow"), true, None::<&str>)?,
                    &MenuItem::with_id(app, "watch-pause-forever", t!("Until I Resume"), true, None::<&str>)?,
                ],
            )?)?;
        }
    }
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&MenuItem::with_id(app, "library", t!("Library"), true, None::<&str>)?)?;
    menu.append(&MenuItem::with_id(app, "settings", t!("Settings"), true, None::<&str>)?)?;
    // The Store (and a Linux package manager) updates its own packages.
    if crate::package::updates_itself() {
        menu.append(&MenuItem::with_id(app, "check-updates", t!("Check for Updates…"), true, None::<&str>)?)?;
    }
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&MenuItem::with_id(app, "quit", t!("Quit Aktar"), true, None::<&str>)?)?;
    Ok(menu)
}

/// "Scrolling Capture" (docs/capture-editor.md in the Mac repo), which
/// says so where it can't run (Wayland).
fn scrolling_capture_item(app: &AppHandle) -> tauri::Result<MenuItem<Wry>> {
    if crate::captures::scrolling::available() {
        MenuItem::with_id(app, "capture-scrolling", t!("Scrolling Capture"), true, None::<&str>)
    } else {
        MenuItem::with_id(app, "capture-scrolling", t!("Scrolling Capture (Not available on Wayland)"), false, None::<&str>)
    }
}

/// Step capture (docs/capture-editor.md in the Mac repo): Start Steps, or
/// while a session runs, Finish Steps… (with the count).
fn steps_item(app: &AppHandle) -> tauri::Result<MenuItem<Wry>> {
    if crate::captures::steps::active() {
        MenuItem::with_id(app, "steps-finish", format!("{} ({})", t!("Finish Steps…"), t!("Steps: {0}", crate::captures::steps::count())), true, None::<&str>)
    } else {
        MenuItem::with_id(app, "steps-start", t!("Start Steps"), true, None::<&str>)
    }
}

/// "Recent Captures": a submenu per capture (its time, and whether it's
/// uploaded) with Upload or Copy Link, Copy, Edit, Pin and Save….
fn recent_captures(app: &AppHandle, recent: &[crate::captures::CaptureInfo]) -> tauri::Result<Submenu<Wry>> {
    let submenu = Submenu::new(app, t!("Recent Captures"), true)?;
    if recent.is_empty() {
        submenu.append(&MenuItem::with_id(app, "capture-none", t!("No captures yet"), false, None::<&str>)?)?;
    }
    for capture in recent {
        let time = chrono::DateTime::from_timestamp_millis(capture.created_at).unwrap_or_default().with_timezone(&chrono::Local);
        let mut title = time.format("%Y-%m-%d %H:%M:%S").to_string();
        if capture.url.is_some() {
            title = format!("{title} ({})", t!("Uploaded"));
        }
        let first = match capture.url {
            Some(_) => MenuItem::with_id(app, format!("capture:copyLink:{}", capture.id), t!("Copy Link"), true, None::<&str>)?,
            None => MenuItem::with_id(app, format!("capture:upload:{}", capture.id), t!("Upload"), true, None::<&str>)?,
        };
        let item = Submenu::with_items(
            app,
            title,
            true,
            &[
                &first,
                &MenuItem::with_id(app, format!("capture:copy:{}", capture.id), t!("Copy"), true, None::<&str>)?,
                &MenuItem::with_id(app, format!("capture:edit:{}", capture.id), t!("Edit"), true, None::<&str>)?,
                &MenuItem::with_id(app, format!("capture:pin:{}", capture.id), t!("Pin"), true, None::<&str>)?,
                &MenuItem::with_id(app, format!("capture:save:{}", capture.id), t!("Save…"), true, None::<&str>)?,
            ],
        )?;
        submenu.append(&item)?;
    }
    Ok(submenu)
}

fn handle_menu(app: &AppHandle, id: &str) {
    if let Some(action) = id.strip_prefix("recording:") {
        let (core, action) = (crate::core::core(app), action.to_string());
        tauri::async_runtime::spawn(async move {
            let _ = crate::recording::session::run_action(&core, &action).await;
        });
        return;
    }
    if let Some((action, capture_id)) = id.strip_prefix("capture:").and_then(|rest| rest.split_once(':')) {
        let core = crate::core::core(app);
        let (action, capture_id) = (action.to_string(), capture_id.to_string());
        tauri::async_runtime::spawn(async move {
            match crate::captures::run_action(&core, &capture_id, &action, Default::default()).await {
                Ok(()) if action == "upload" => crate::captures::changed(&core),
                Ok(()) => {}
                Err(error) => crate::uploads::show_notification(&core, &t!("Recent Captures"), &error),
            }
        });
        return;
    }
    match id {
        "open-panel" => panel::show(app),
        "upload-clipboard" => crate::uploads::upload_clipboard_in_background(&crate::core::core(app), false),
        "capture" => crate::capture::start(&crate::core::core(app), false),
        "record" => crate::capture::start_recording(&crate::core::core(app)),
        "capture-scrolling" => crate::capture::start_scrolling(&crate::core::core(app)),
        "steps-start" => crate::captures::steps::start(&crate::core::core(app)),
        "steps-finish" => crate::captures::steps::request_finish(&crate::core::core(app)),
        "read-qr" => crate::qr_reader::start(&crate::core::core(app)),
        "copy-text" => crate::text_reader::start(&crate::core::core(app)),
        "share-once" => crate::share_once::request_from_tray(app),
        "edge-limited-upload" => crate::edge::commands::request_limited_upload(app),
        "capture-stop-waiting" => crate::capture::stop_waiting(),
        "library" => crate::windows::open(app, AppWindow::Library),
        "settings" => crate::windows::open(app, AppWindow::Settings),
        "check-updates" => crate::updater::check_now(app),
        // Off the UI thread: they write the folder list.
        "watch-pause-hour" => watch_pause(app, Some(60)),
        "watch-pause-tomorrow" => watch_pause(app, Some(crate::watched::minutes_until_tomorrow())),
        "watch-pause-forever" => watch_pause(app, None),
        "watch-resume" => {
            let core = crate::core::core(app);
            tauri::async_runtime::spawn_blocking(move || crate::watched::resume(&core));
        }
        "quit" => crate::quit(app),
        _ => {}
    }
}

fn watch_pause(app: &AppHandle, minutes: Option<u64>) {
    let core = crate::core::core(app);
    tauri::async_runtime::spawn_blocking(move || crate::watched::pause(&core, minutes));
}

/// Whether the menu was last built with a destination that has Edge.
static HAD_EDGE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Destinations changed: the menu is rebuilt when Upload with a Download
/// Limit… comes or goes with the last destination with Edge.
pub fn destinations_changed(core: &crate::core::Core) {
    let has_edge = core.destinations.all().iter().any(|destination| destination.edge.is_some());
    if has_edge != HAD_EDGE.load(std::sync::atomic::Ordering::SeqCst) {
        let app = core.app.clone();
        let _ = core.app.run_on_main_thread(move || refresh_menu(&app));
    }
}

/// Rebuilt after a language change.
pub fn refresh_menu(app: &AppHandle) {
    if let (Some(tray), Ok(menu)) = (app.tray_by_id(TRAY_ID), menu(app)) {
        let _ = tray.set_menu(Some(menu));
    }
}

/// Called when Windows switches between light and dark mode.
pub fn refresh_icon(app: &AppHandle) {
    if let (Some(tray), Ok(icon)) = (app.tray_by_id(TRAY_ID), current_icon()) {
        let _ = tray.set_icon(Some(icon));
    }
}

/// Keeps the icon's color in step with the taskbar. The taskbar follows the
/// "Windows mode" setting, which can differ from (and change without) the
/// "app mode" that the webviews and their theme events reflect.
pub fn follow_taskbar_theme(app: &AppHandle) {
    let app = app.clone();
    system::watch_theme(move || refresh_icon(&app));
}

fn current_icon() -> tauri::Result<Image<'static>> {
    let bytes = if system::taskbar_uses_light_theme() { ICON_FOR_LIGHT_TASKBAR } else { ICON_FOR_DARK_TASKBAR };
    if crate::recording::session::is_recording() {
        if let Some(image) = with_red_dot(bytes) {
            return Ok(image);
        }
    }
    Image::from_bytes(bytes)
}

/// The icon with a red dot in its bottom-right corner, while recording.
fn with_red_dot(bytes: &[u8]) -> Option<Image<'static>> {
    let mut icon = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (width, height) = icon.dimensions();
    let radius = f64::from(width.min(height)) * 0.22;
    let (center_x, center_y) = (f64::from(width) - radius - 0.5, f64::from(height) - radius - 0.5);
    for (x, y, pixel) in icon.enumerate_pixels_mut() {
        let distance = ((f64::from(x) - center_x).powi(2) + (f64::from(y) - center_y).powi(2)).sqrt();
        if distance <= radius {
            *pixel = image::Rgba([232, 17, 35, 255]);
        }
    }
    Some(Image::new_owned(icon.into_raw(), width, height))
}
