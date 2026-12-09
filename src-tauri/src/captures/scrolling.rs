//! Scrolling capture (the Mac repo's docs/capture-editor.md, "Scrolling
//! capture", AKT-56): S on an area in the overlay, its toolbar's button or
//! the tray's Scrolling Capture. The overlay goes, a small toolbar window
//! (src/windows/capture/Scrolling.tsx) comes up beside the area, and the
//! area is captured every 100 ms while the user scrolls (or Auto-scroll
//! sends wheel clicks: SendInput on Windows, XTEST on X11). `stitch` puts
//! the frames together; Done (Enter) keeps the result as a capture and runs
//! "After a capture", Esc drops it. A frame without overlap, or 30,000
//! pixels, ends it with what's there and a notification.
//!
//! Windows and Linux on X11 only: on Wayland no app can read the screen
//! again and again (the menu item says so).
//!
//! The frames are read on a thread of their own; on Windows the toolbar is
//! kept out of them (`exclude_from_capture`), on X11 it's placed outside
//! the area when there's room.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

use super::overlay::Area;
use super::stitch::{Direction, Push, Stitcher, MAX_LENGTH};
use crate::core::SharedCore;
use crate::quick_share::Origin;
use crate::t;

pub const LABEL: &str = "capture-scrolling";
/// Emitted when the stitched image or the toolbar's state changed.
pub const EVENT_CHANGED: &str = "scroll-capture-changed";
const INTERVAL: Duration = Duration::from_millis(100);
/// Auto-scroll sends a wheel click every this many frames.
const SCROLL_EVERY: u32 = 2;
/// With Auto-scroll, this many frames without movement are the end of the
/// page: the capture is done.
const STILL_FRAMES: u32 = 12;
/// The preview's pixels across, at most.
const PREVIEW_ACROSS: usize = 160;
/// The toolbar's size, in logical pixels, and its gap to the area.
const TOOLBAR: (f64, f64) = (300.0, 460.0);
const GAP: i32 = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Running,
    Done,
    Cancelled,
}

struct Session {
    id: u64,
    /// The area, in physical pixels of the virtual screen.
    area: Area,
    direction: Direction,
    auto_scroll: bool,
    auto_scroll_available: bool,
    stitcher: Option<Stitcher>,
    state: State,
    note: Option<String>,
    origin: Option<Origin>,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// What the toolbar shows.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScrollInfo {
    pub direction: Direction,
    pub auto_scroll: bool,
    pub auto_scroll_available: bool,
    /// The stitched length so far, in pixels along the scroll.
    pub length: usize,
    pub max_length: usize,
    pub frames: usize,
    pub note: Option<String>,
}

/// Whether scrolling capture can run here: Windows, and Linux on X11.
#[cfg(windows)]
pub fn available() -> bool {
    true
}

#[cfg(target_os = "linux")]
pub fn available() -> bool {
    !crate::linux::is_wayland()
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn available() -> bool {
    false
}

/// Where the toolbar goes (physical pixels): right of the area, else left
/// of it, else at the top right corner inside it; on the area's monitor.
pub fn toolbar_place(area: Area, monitor: (i32, i32, u32, u32), size: (u32, u32)) -> (i32, i32) {
    let (left, top, width, height) = monitor;
    let (right, bottom) = (left + width as i32, top + height as i32);
    let (toolbar_width, toolbar_height) = (size.0 as i32, size.1 as i32);
    let y = area.y.clamp(top, (bottom - toolbar_height).max(top));
    if area.x + area.width + GAP + toolbar_width <= right {
        return (area.x + area.width + GAP, y);
    }
    if area.x - GAP - toolbar_width >= left {
        return (area.x - GAP - toolbar_width, y);
    }
    ((area.x + area.width - toolbar_width - GAP).max(left), (area.y + GAP).max(top))
}

/// Starts it on `area` (physical pixels of the virtual screen) of the
/// monitor `monitor` (left, top, width, height) at `scale`.
pub fn start(core: &SharedCore, area: Area, monitor: (i32, i32, u32, u32), scale: f64, origin: Origin) -> Result<(), String> {
    if !available() {
        return Err(t!("Not available on Wayland"));
    }
    let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    {
        let mut session = SESSION.lock().unwrap();
        if session.as_ref().is_some_and(|session| session.state == State::Running) {
            return Err("A scrolling capture is running".into());
        }
        *session = Some(Session {
            id,
            area,
            direction: Direction::Vertical,
            auto_scroll: false,
            auto_scroll_available: false,
            stitcher: None,
            state: State::Running,
            note: None,
            origin: Some(origin),
        });
    }
    let app = core.app.clone();
    let size = ((TOOLBAR.0 * scale) as u32, (TOOLBAR.1 * scale) as u32);
    let place = toolbar_place(area, monitor, size);
    tauri::async_runtime::spawn(async move {
        let built = WebviewWindowBuilder::new(&app, LABEL, WebviewUrl::App("index.html#/scrolling".into()))
            .title(format!("{} - Aktar", t!("Scrolling Capture")))
            .background_color(crate::windows::background_color())
            .inner_size(TOOLBAR.0, TOOLBAR.1)
            .resizable(false)
            .maximizable(false)
            .minimizable(false)
            .skip_taskbar(true)
            .always_on_top(true)
            .visible(false)
            .build();
        match built {
            Ok(window) => {
                let _ = window.set_position(tauri::PhysicalPosition::new(place.0, place.1));
                #[cfg(windows)]
                if let Ok(hwnd) = window.hwnd() {
                    super::grab_windows::exclude_from_capture(hwnd.0 as isize);
                }
                let _ = window.show();
                let _ = window.set_focus();
            }
            Err(error) => log::error!("Could not open the scrolling capture toolbar: {error}"),
        }
    });
    let core = core.clone();
    std::thread::Builder::new().name("scrolling-capture".into()).spawn(move || run(&core, id)).map_err(|error| error.to_string())?;
    Ok(())
}

pub fn info() -> Option<ScrollInfo> {
    let guard = SESSION.lock().unwrap();
    let session = guard.as_ref()?;
    Some(ScrollInfo {
        direction: session.direction,
        auto_scroll: session.auto_scroll,
        auto_scroll_available: session.auto_scroll_available,
        length: session.stitcher.as_ref().map_or(0, Stitcher::length),
        max_length: MAX_LENGTH,
        frames: session.stitcher.as_ref().map_or(0, Stitcher::frames_used),
        note: session.note.clone(),
    })
}

/// The stitched image so far, small, as PNG bytes.
pub fn preview() -> Option<Vec<u8>> {
    let (width, height, rgba) = {
        let guard = SESSION.lock().unwrap();
        let stitcher = guard.as_ref()?.stitcher.as_ref()?;
        stitcher.image(stitcher.across().div_ceil(PREVIEW_ACROSS))
    };
    let image = image::RgbaImage::from_raw(width as u32, height as u32, rgba)?;
    super::encode_png(&image).ok()
}

/// The toolbar's direction and Auto-scroll. A new direction starts over
/// from what's on screen now.
pub fn set(core: &SharedCore, direction: Option<Direction>, auto_scroll: Option<bool>) {
    {
        let mut guard = SESSION.lock().unwrap();
        let Some(session) = guard.as_mut() else { return };
        if let Some(direction) = direction.filter(|direction| *direction != session.direction) {
            session.direction = direction;
            session.stitcher = None;
            session.note = None;
        }
        if let Some(auto_scroll) = auto_scroll {
            session.auto_scroll = auto_scroll && session.auto_scroll_available;
        }
    }
    core.emit(EVENT_CHANGED, ());
}

/// Done (keep it) or Esc (drop it).
pub fn finish(done: bool) {
    if let Some(session) = SESSION.lock().unwrap().as_mut().filter(|session| session.state == State::Running) {
        session.state = if done { State::Done } else { State::Cancelled };
    }
}

/// What reads the screen and scrolls, per platform.
#[cfg(windows)]
struct Screen;

#[cfg(windows)]
impl Screen {
    fn open() -> Result<Self, String> {
        Ok(Screen)
    }
    fn can_scroll(&self) -> bool {
        true
    }
    fn grab(&self, area: Area) -> Option<Vec<u8>> {
        super::grab_windows::grab_rect(area.x, area.y, area.width as u32, area.height as u32)
    }
    fn scroll(&self, x: i32, y: i32, horizontal: bool) {
        super::grab_windows::scroll_wheel(x, y, horizontal);
    }
}

#[cfg(target_os = "linux")]
struct Screen(super::grab_linux::X11Session);

#[cfg(target_os = "linux")]
impl Screen {
    fn open() -> Result<Self, String> {
        super::grab_linux::X11Session::new().map(Screen)
    }
    fn can_scroll(&self) -> bool {
        self.0.can_scroll()
    }
    fn grab(&self, area: Area) -> Option<Vec<u8>> {
        self.0.grab(area.x, area.y, area.width as u32, area.height as u32).inspect_err(|error| log::warn!("Scrolling capture: {error}")).ok()
    }
    fn scroll(&self, x: i32, y: i32, horizontal: bool) {
        self.0.scroll(x, y, horizontal);
    }
}

/// A Mac build is for development: nothing to read.
#[cfg(not(any(windows, target_os = "linux")))]
struct Screen;

#[cfg(not(any(windows, target_os = "linux")))]
impl Screen {
    fn open() -> Result<Self, String> {
        Err("Scrolling capture isn't available on this platform".into())
    }
    fn can_scroll(&self) -> bool {
        false
    }
    fn grab(&self, _area: Area) -> Option<Vec<u8>> {
        None
    }
    fn scroll(&self, _x: i32, _y: i32, _horizontal: bool) {}
}

/// The session's thread: a frame every `INTERVAL` until Done, Esc, the
/// toolbar closing, no overlap or the maximum length.
fn run(core: &SharedCore, id: u64) {
    let screen = match Screen::open() {
        Ok(screen) => screen,
        Err(error) => {
            log::warn!("Scrolling capture couldn't read the screen: {error}");
            if let Some(session) = SESSION.lock().unwrap().as_mut().filter(|session| session.id == id) {
                session.state = State::Cancelled;
            }
            end(core, id);
            crate::uploads::show_notification(core, &t!("Capture couldn’t start"), &error);
            return;
        }
    };
    if let Some(session) = SESSION.lock().unwrap().as_mut().filter(|session| session.id == id) {
        session.auto_scroll_available = screen.can_scroll();
    }
    core.emit(EVENT_CHANGED, ());
    let mut ticks: u32 = 0;
    let mut still: u32 = 0;
    let mut seen_window = false;
    loop {
        std::thread::sleep(INTERVAL);
        // The toolbar closed with its close button: as Esc.
        let window_up = core.app.get_webview_window(LABEL).is_some();
        seen_window |= window_up;
        let (area, direction, auto_scroll) = {
            let mut guard = SESSION.lock().unwrap();
            let Some(session) = guard.as_mut().filter(|session| session.id == id) else { return };
            if seen_window && !window_up && session.state == State::Running {
                session.state = State::Cancelled;
            }
            if session.state != State::Running {
                break;
            }
            (session.area, session.direction, session.auto_scroll)
        };
        let Some(frame) = screen.grab(area) else { continue };
        let (width, height) = (area.width as usize, area.height as usize);
        let changed = {
            let mut guard = SESSION.lock().unwrap();
            let Some(session) = guard.as_mut().filter(|session| session.id == id) else { return };
            match session.stitcher.as_mut() {
                None => {
                    session.stitcher = Some(Stitcher::new(direction, width, height, &frame, MAX_LENGTH));
                    still = 0;
                    true
                }
                Some(stitcher) => match stitcher.push(width, height, &frame) {
                    Push::Used(_) => {
                        still = 0;
                        true
                    }
                    Push::Skipped => {
                        still += 1;
                        if auto_scroll && still >= STILL_FRAMES && stitcher.frames_used() > 1 {
                            // The end of the page.
                            session.state = State::Done;
                        }
                        false
                    }
                    // Nothing stitched yet: the first frame still had
                    // something going away on it (KDE fades the overlay
                    // out), so this frame starts the capture instead.
                    Push::NoOverlap if stitcher.frames_used() == 1 => {
                        *stitcher = Stitcher::new(direction, width, height, &frame, MAX_LENGTH);
                        still = 0;
                        true
                    }
                    Push::NoOverlap => {
                        session.note = Some(t!("The page moved too far between two frames, so the scrolling capture stopped there."));
                        session.state = State::Done;
                        true
                    }
                    Push::Limit => {
                        session.note = Some(t!("The scrolling capture reached its maximum length of {0} pixels.", MAX_LENGTH));
                        session.state = State::Done;
                        true
                    }
                },
            }
        };
        if changed {
            core.emit(EVENT_CHANGED, ());
        }
        if auto_scroll {
            ticks += 1;
            if ticks.is_multiple_of(SCROLL_EVERY) {
                screen.scroll(area.x + area.width / 2, area.y + area.height / 2, direction == Direction::Horizontal);
            }
        }
    }
    end(core, id);
}

/// Closes the toolbar; with Done, the stitched image becomes a capture and
/// goes where "After a capture" says.
fn end(core: &SharedCore, id: u64) {
    let session = {
        let mut guard = SESSION.lock().unwrap();
        if guard.as_ref().is_none_or(|session| session.id != id) {
            return;
        }
        guard.take()
    };
    if let Some(window) = core.app.get_webview_window(LABEL) {
        let _ = window.destroy();
    }
    let Some(mut session) = session else { return };
    if session.state != State::Done {
        return;
    }
    let Some(stitcher) = session.stitcher.take() else { return };
    let (width, height, rgba) = stitcher.image(1);
    let Some(image) = image::RgbaImage::from_raw(width as u32, height as u32, rgba) else { return };
    let created = super::encode_png(&image).and_then(|png| core.captures.create(&png).map_err(|error| error.to_string()));
    let capture_id = match created {
        Ok(capture_id) => capture_id,
        Err(error) => {
            crate::uploads::show_notification(core, &t!("Scrolling Capture"), &error);
            return;
        }
    };
    if let Some(note) = &session.note {
        crate::uploads::show_notification(core, &t!("Scrolling Capture"), note);
    }
    let origin = session.origin.take().unwrap_or_default();
    let core = core.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(error) = super::overlay::deliver(&core, &capture_id, "default", origin, None).await {
            crate::uploads::show_notification(&core, &t!("Scrolling Capture"), &error);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_toolbar_goes_beside_the_area() {
        let monitor = (0, 0, 1920, 1080);
        let size = (300, 460);
        // Room on the right.
        assert_eq!(toolbar_place(Area { x: 100, y: 100, width: 800, height: 600 }, monitor, size), (912, 100));
        // Only on the left.
        assert_eq!(toolbar_place(Area { x: 1000, y: 700, width: 900, height: 300 }, monitor, size), (688, 620));
        // The whole monitor: inside, top right.
        assert_eq!(toolbar_place(Area { x: 0, y: 0, width: 1920, height: 1080 }, monitor, size), (1608, 12));
        // A second monitor to the right.
        assert_eq!(toolbar_place(Area { x: 1920, y: 0, width: 400, height: 300 }, (1920, 0, 1920, 1080), size), (2332, 0));
    }
}
