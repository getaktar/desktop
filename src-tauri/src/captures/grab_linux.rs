//! Linux: the stills of every monitor and the windows on them, for the
//! capture overlay (the Mac repo's docs/capture-editor.md).
//!
//! - Monitors come from GDK (on the UI thread): their logical geometry and
//!   scale, so physical pixels are geometry x scale.
//! - X11: each monitor's still is a GetImage of the root window, and the
//!   windows to pick are `_NET_CLIENT_LIST_STACKING` with their frames.
//! - Wayland: no app can read the screen or other windows, so the still is
//!   the screenshot portal's (`interactive=false`; GNOME and KDE ask once
//!   whether Aktar may take screenshots), sliced per monitor, and window
//!   mode isn't offered.

use std::path::{Path, PathBuf};

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, ImageFormat, ImageOrder, MapState, Window};

/// A monitor as GDK has it: `index` is GDK's, for a full-screen window on
/// it; the rest in physical pixels (X11 root coordinates on X11).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Monitor {
    pub index: i32,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    /// Logical geometry, which the portal's still is laid out in.
    pub logical: (i32, i32, i32, i32),
}

/// A top-level window's frame, in physical pixels of the root window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowFrame {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// GDK's monitors. Must run on the UI thread.
pub fn monitors_on_ui_thread() -> Vec<Monitor> {
    use gtk::gdk::prelude::MonitorExt;
    let Some(display) = gtk::gdk::Display::default() else { return Vec::new() };
    (0..display.n_monitors())
        .filter_map(|index| {
            let monitor = display.monitor(index)?;
            let geometry = monitor.geometry();
            let scale = monitor.scale_factor().max(1);
            Some(Monitor {
                index,
                x: geometry.x() * scale,
                y: geometry.y() * scale,
                width: (geometry.width() * scale).max(0) as u32,
                height: (geometry.height() * scale).max(0) as u32,
                scale: f64::from(scale),
                logical: (geometry.x(), geometry.y(), geometry.width(), geometry.height()),
            })
        })
        .collect()
}

/// Puts a window full screen on GDK's monitor `index`, above the others.
/// Works on Wayland too, where a window can't be placed. UI thread only.
pub fn fullscreen_on_monitor(window: &tauri::WebviewWindow, index: i32) {
    use gtk::prelude::{GtkWindowExt, WidgetExt};
    let Ok(gtk_window) = window.gtk_window() else { return };
    gtk_window.set_keep_above(true);
    if let Some(screen) = WidgetExt::screen(&gtk_window) {
        gtk_window.fullscreen_on_monitor(&screen, index);
    }
}

fn error(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// X11: each monitor's pixels (RGBA) and the windows, front to back.
pub fn x11_capture(monitors: &[Monitor]) -> Result<(Vec<Vec<u8>>, Vec<WindowFrame>), String> {
    let (connection, screen_number) = x11rb::connect(None).map_err(error)?;
    let root = connection.setup().roots.get(screen_number).ok_or("No X screen")?.root;
    let mut stills = Vec::new();
    for monitor in monitors {
        stills.push(get_image(&connection, screen_number, monitor.x, monitor.y, monitor.width, monitor.height)?);
    }
    let windows = x11_windows(&connection, root).unwrap_or_default();
    Ok((stills, windows))
}

/// A rectangle of the root window (X11 root coordinates) as RGBA rows.
fn get_image(connection: &impl Connection, screen_number: usize, x: i32, y: i32, width: u32, height: u32) -> Result<Vec<u8>, String> {
    let setup = connection.setup();
    let screen = setup.roots.get(screen_number).ok_or("No X screen")?;
    let reply = connection
        .get_image(ImageFormat::Z_PIXMAP, screen.root, x as i16, y as i16, width as u16, height as u16, !0)
        .map_err(error)?
        .reply()
        .map_err(error)?;
    let bits = setup.pixmap_formats.iter().find(|format| format.depth == reply.depth).map(|format| format.bits_per_pixel);
    let visual = screen.allowed_depths.iter().flat_map(|depth| depth.visuals.iter()).find(|visual| visual.visual_id == reply.visual);
    let masks = visual.map(|visual| (visual.red_mask, visual.green_mask, visual.blue_mask));
    if bits != Some(32) || masks != Some((0xff0000, 0xff00, 0xff)) {
        return Err(format!("Unsupported X image format: depth {}, {bits:?} bits, masks {masks:?}", reply.depth));
    }
    let expected = width as usize * height as usize * 4;
    if reply.data.len() < expected {
        return Err("Short X image".into());
    }
    let mut pixels = reply.data;
    pixels.truncate(expected);
    let lsb = setup.image_byte_order == ImageOrder::LSB_FIRST;
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let (r, g, b) = if lsb { (pixel[2], pixel[1], pixel[0]) } else { (pixel[1], pixel[2], pixel[3]) };
        pixel.copy_from_slice(&[r, g, b, 255]);
    }
    Ok(pixels)
}

/// Scrolling capture on X11: one connection for the whole session, for
/// the area's frames and, with XTEST, Auto-scroll's wheel clicks.
pub struct X11Session {
    connection: x11rb::rust_connection::RustConnection,
    screen_number: usize,
    root: Window,
    xtest: bool,
}

impl X11Session {
    pub fn new() -> Result<Self, String> {
        use x11rb::connection::RequestConnection as _;
        let (connection, screen_number) = x11rb::connect(None).map_err(error)?;
        let root = connection.setup().roots.get(screen_number).ok_or("No X screen")?.root;
        let xtest = connection.extension_information(x11rb::protocol::xtest::X11_EXTENSION_NAME).ok().flatten().is_some();
        Ok(Self { connection, screen_number, root, xtest })
    }

    /// Whether Auto-scroll can send wheel clicks (the XTEST extension).
    pub fn can_scroll(&self) -> bool {
        self.xtest
    }

    pub fn grab(&self, x: i32, y: i32, width: u32, height: u32) -> Result<Vec<u8>, String> {
        get_image(&self.connection, self.screen_number, x, y, width, height)
    }

    /// One wheel click (button 5 down, or 7 right) with the pointer moved
    /// to the point first.
    pub fn scroll(&self, x: i32, y: i32, horizontal: bool) -> bool {
        use x11rb::protocol::xproto::{BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, MOTION_NOTIFY_EVENT};
        use x11rb::protocol::xtest::ConnectionExt as _;
        if !self.xtest {
            return false;
        }
        let button = if horizontal { 7 } else { 5 };
        let sent = (|| -> Result<(), x11rb::errors::ConnectionError> {
            self.connection.xtest_fake_input(MOTION_NOTIFY_EVENT, 0, 0, self.root, x as i16, y as i16, 0)?;
            self.connection.xtest_fake_input(BUTTON_PRESS_EVENT, button, 0, self.root, 0, 0, 0)?;
            self.connection.xtest_fake_input(BUTTON_RELEASE_EVENT, button, 0, self.root, 0, 0, 0)?;
            self.connection.flush()?;
            Ok(())
        })();
        sent.is_ok()
    }
}

fn atom(connection: &impl Connection, name: &str) -> Option<u32> {
    Some(connection.intern_atom(false, name.as_bytes()).ok()?.reply().ok()?.atom)
}

fn cardinals(connection: &impl Connection, window: Window, property: u32, count: u32) -> Vec<u32> {
    connection
        .get_property(false, window, property, AtomEnum::CARDINAL, 0, count)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .and_then(|reply| reply.value32().map(Iterator::collect))
        .unwrap_or_default()
}

/// Left, right, top and bottom from a `_NET_FRAME_EXTENTS` or
/// `_GTK_FRAME_EXTENTS` property (zeros when it isn't set).
fn extents_of(values: &[u32]) -> [i32; 4] {
    <[u32; 4]>::try_from(values).unwrap_or([0; 4]).map(|value| value.min(200) as i32)
}

/// A window's frame on the root window: the client window at `x`, `y`
/// grown by the window manager's decorations (`_NET_FRAME_EXTENTS`) and
/// shrunk by a client-side decorated window's invisible shadow margin
/// (`_GTK_FRAME_EXTENTS`: GTK and libadwaita apps), so a click takes the
/// window as it's seen, not a band of the desktop around it.
fn frame_of(x: i32, y: i32, width: i32, height: i32, decorations: [i32; 4], shadow: [i32; 4]) -> WindowFrame {
    let [left, right, top, bottom] = decorations;
    let [shadow_left, shadow_right, shadow_top, shadow_bottom] = shadow;
    WindowFrame {
        x: x - left + shadow_left,
        y: y - top + shadow_top,
        width: width + left + right - shadow_left - shadow_right,
        height: height + top + bottom - shadow_top - shadow_bottom,
    }
}

/// Whether a window of these `_NET_WM_WINDOW_TYPE`s can be picked: not the
/// desktop (KDE's and others' full-screen wallpaper window, which would
/// take every click as the whole screen) or a dock (panels, the taskbar),
/// as the Mac leaves out desktop elements.
fn pickable(types: &[u32], skipped: &[u32]) -> bool {
    !types.iter().any(|kind| skipped.contains(kind))
}

/// The managed windows, front to back, without Aktar's own, the desktop
/// and docks.
fn x11_windows(connection: &impl Connection, root: Window) -> Option<Vec<WindowFrame>> {
    Some(x11_window_list(connection, root)?.into_iter().map(|(_, frame)| frame).collect())
}

/// X11: the windows to pick with their titles (`_NET_WM_NAME`, else
/// `WM_NAME`), front to back, for the local API's `windowTitle`.
pub fn x11_titled_windows() -> Result<Vec<(String, WindowFrame)>, String> {
    let (connection, screen_number) = x11rb::connect(None).map_err(error)?;
    let root = connection.setup().roots.get(screen_number).ok_or("No X screen")?.root;
    let name = atom(&connection, "_NET_WM_NAME");
    let utf8 = atom(&connection, "UTF8_STRING");
    let title = |window: Window| -> String {
        let read = |property: u32, kind: u32| {
            connection
                .get_property(false, window, property, kind, 0, 1024)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .map(|reply| String::from_utf8_lossy(&reply.value).into_owned())
                .filter(|text| !text.is_empty())
        };
        let wide = match (name, utf8) {
            (Some(name), Some(utf8)) => read(name, utf8),
            _ => None,
        };
        wide.or_else(|| read(u32::from(AtomEnum::WM_NAME), u32::from(AtomEnum::STRING))).unwrap_or_default()
    };
    let list = x11_window_list(&connection, root).unwrap_or_default();
    Ok(list.into_iter().map(|(window, frame)| (title(window), frame)).collect())
}

fn x11_window_list(connection: &impl Connection, root: Window) -> Option<Vec<(Window, WindowFrame)>> {
    let stacking = atom(connection, "_NET_CLIENT_LIST_STACKING")?;
    let pid_atom = atom(connection, "_NET_WM_PID")?;
    let extents_atom = atom(connection, "_NET_FRAME_EXTENTS")?;
    let type_atom = atom(connection, "_NET_WM_WINDOW_TYPE");
    let gtk_extents_atom = atom(connection, "_GTK_FRAME_EXTENTS");
    let skipped: Vec<u32> = ["_NET_WM_WINDOW_TYPE_DESKTOP", "_NET_WM_WINDOW_TYPE_DOCK"].iter().filter_map(|name| atom(connection, name)).collect();
    let reply = connection.get_property(false, root, stacking, AtomEnum::WINDOW, 0, 4096).ok()?.reply().ok()?;
    let windows: Vec<Window> = reply.value32()?.collect();
    let own = std::process::id();
    let mut frames = Vec::new();
    for &window in windows.iter().rev() {
        let Some(attributes) = connection.get_window_attributes(window).ok().and_then(|cookie| cookie.reply().ok()) else { continue };
        if attributes.map_state != MapState::VIEWABLE {
            continue;
        }
        if cardinals(connection, window, pid_atom, 1).first() == Some(&own) {
            continue;
        }
        if let Some(type_atom) = type_atom {
            let types: Vec<u32> = connection
                .get_property(false, window, type_atom, AtomEnum::ATOM, 0, 16)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .and_then(|reply| reply.value32().map(Iterator::collect))
                .unwrap_or_default();
            if !pickable(&types, &skipped) {
                continue;
            }
        }
        let Some(geometry) = connection.get_geometry(window).ok().and_then(|cookie| cookie.reply().ok()) else { continue };
        let Some(origin) = connection.translate_coordinates(window, root, 0, 0).ok().and_then(|cookie| cookie.reply().ok()) else { continue };
        let decorations = extents_of(&cardinals(connection, window, extents_atom, 4));
        let shadow = gtk_extents_atom.map(|atom| extents_of(&cardinals(connection, window, atom, 4))).unwrap_or([0; 4]);
        let frame = frame_of(i32::from(origin.dst_x), i32::from(origin.dst_y), i32::from(geometry.width), i32::from(geometry.height), decorations, shadow);
        if frame.width > 1 && frame.height > 1 {
            frames.push((window, frame));
        }
    }
    Some(frames)
}

/// Wayland: the whole desktop through the screenshot portal, without its
/// dialog. Err when the portal refused or isn't there.
pub async fn portal_still() -> Result<PathBuf, String> {
    async fn request() -> Result<PathBuf, String> {
        use ashpd::desktop::screenshot::Screenshot as Request;
        let response = Request::request().interactive(false).modal(false).send().await.map_err(error)?.response().map_err(error)?;
        url::Url::parse(response.uri().as_str()).ok().and_then(|uri| uri.to_file_path().ok()).ok_or_else(|| format!("Unexpected screenshot location {}", response.uri()))
    }
    crate::linux::on_portal_runtime(request()).await.unwrap_or_else(|| Err("The portal runtime isn't running".into()))
}

/// The part of the portal's still each monitor shows: the still covers
/// the monitors' logical bounding box at one scale (the still's width
/// over the box's), which is exact for one monitor and for monitors of
/// the same scale.
pub fn slices(monitors: &[Monitor], still_width: u32, still_height: u32) -> Vec<(u32, u32, u32, u32)> {
    let left = monitors.iter().map(|monitor| monitor.logical.0).min().unwrap_or(0);
    let top = monitors.iter().map(|monitor| monitor.logical.1).min().unwrap_or(0);
    let right = monitors.iter().map(|monitor| monitor.logical.0 + monitor.logical.2).max().unwrap_or(1);
    let scale = f64::from(still_width) / f64::from((right - left).max(1));
    monitors
        .iter()
        .map(|monitor| {
            let (x, y, width, height) = monitor.logical;
            let px = ((f64::from(x - left) * scale).round() as u32).min(still_width.saturating_sub(1));
            let py = ((f64::from(y - top) * scale).round() as u32).min(still_height.saturating_sub(1));
            let pw = ((f64::from(width) * scale).round() as u32).clamp(1, still_width - px);
            let ph = ((f64::from(height) * scale).round() as u32).clamp(1, still_height - py);
            (px, py, pw, ph)
        })
        .collect()
}

thread_local! {
    /// The file the current drag carries, for the windows' drag-data-get.
    static DRAGGED: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    /// The windows (by label) that answer drag-data-get already.
    static CONNECTED: std::cell::RefCell<std::collections::HashSet<String>> = std::cell::RefCell::new(Default::default());
}

/// Drags `path` out of `window` (the quick access card) as a file. UI
/// thread only, while the button is down.
pub fn drag_file(window: &tauri::WebviewWindow, path: &Path) {
    use gtk::prelude::WidgetExt;
    let Ok(gtk_window) = window.gtk_window() else { return };
    let Ok(uri) = url::Url::from_file_path(path) else { return };
    DRAGGED.with(|dragged| *dragged.borrow_mut() = Some(uri.to_string()));
    let label = window.label().to_string();
    let first = CONNECTED.with(|connected| connected.borrow_mut().insert(label));
    if first {
        gtk_window.connect_drag_data_get(|_, _, data, _, _| {
            if let Some(uri) = DRAGGED.with(|dragged| dragged.borrow().clone()) {
                data.set_uris(&[uri.as_str()]);
            }
        });
    }
    let targets = gtk::TargetList::new(&[gtk::TargetEntry::new("text/uri-list", gtk::TargetFlags::OTHER_APP, 0)]);
    let event = gtk::current_event();
    gtk_window.drag_begin_with_coordinates(&targets, gtk::gdk::DragAction::COPY, 1, event.as_ref(), -1, -1);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(index: i32, logical: (i32, i32, i32, i32), scale: i32) -> Monitor {
        Monitor {
            index,
            x: logical.0 * scale,
            y: logical.1 * scale,
            width: (logical.2 * scale) as u32,
            height: (logical.3 * scale) as u32,
            scale: f64::from(scale),
            logical,
        }
    }

    #[test]
    fn frames_without_csd_shadows() {
        // A server-side decorated window: the title bar and borders count.
        assert_eq!(frame_of(110, 140, 600, 400, [5, 5, 30, 5], [0; 4]), WindowFrame { x: 105, y: 110, width: 610, height: 435 });
        // A GTK 4 window with a 24 px shadow margin (23 on top) around it.
        assert_eq!(frame_of(100, 100, 700, 400, [0; 4], [24, 24, 23, 25]), WindowFrame { x: 124, y: 123, width: 652, height: 352 });
        assert_eq!(extents_of(&[1, 2, 3]), [0; 4]);
        assert_eq!(extents_of(&[1, 2, 3, 900]), [1, 2, 3, 200]);
    }

    #[test]
    fn leaves_out_the_desktop_and_docks() {
        let (desktop, dock, normal, dialog) = (1, 2, 3, 4);
        let skipped = [desktop, dock];
        assert!(!pickable(&[desktop], &skipped));
        // KDE's panel: dock, KDE override, normal.
        assert!(!pickable(&[dock, 99, normal], &skipped));
        assert!(pickable(&[normal], &skipped));
        assert!(pickable(&[dialog], &skipped));
        // No type set: a normal window.
        assert!(pickable(&[], &skipped));
    }

    #[test]
    fn slices_the_portal_still_per_monitor() {
        // One HiDPI monitor: the still is in physical pixels.
        assert_eq!(slices(&[monitor(0, (0, 0, 1440, 900), 2)], 2880, 1800), vec![(0, 0, 2880, 1800)]);
        // Two side by side at the same scale.
        let two = [monitor(0, (0, 0, 1920, 1080), 1), monitor(1, (1920, 0, 1280, 1024), 1)];
        assert_eq!(slices(&two, 3200, 1080), vec![(0, 0, 1920, 1080), (1920, 0, 1280, 1024)]);
    }
}
