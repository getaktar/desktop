//! Windows: the stills of every monitor and the windows on them, for the
//! capture overlay. Only std and windows-sys, so it type-checks on its own.
//!
//! The process is per-monitor DPI aware (Tauri asks for PerMonitorV2), so
//! every rectangle here is in physical pixels of the virtual screen. The
//! still is a GDI copy of the screen (BitBlt with CAPTUREBLT, which brings
//! layered windows along); DWM composes the desktop, so hardware
//! accelerated windows come out as shown.

use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC, GetDIBits, GetMonitorInfoW, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, HDC, HMONITOR, MONITORINFO, SRCCOPY,
};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible, GWL_EXSTYLE, WS_EX_TOOLWINDOW,
};

/// A monitor, in physical pixels of the virtual screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Monitor {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// Its scale (effective DPI / 96).
    pub scale: f64,
}

/// A top-level window's frame (without the invisible resize borders), in
/// physical pixels of the virtual screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowFrame {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    /// The HWND, for recording the window (`crate::recording`).
    pub handle: isize,
}

pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn each(monitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the Vec passed to EnumDisplayMonitors below,
        // alive for the whole call.
        let list = unsafe { &mut *(data as *mut Vec<Monitor>) };
        let mut info: MONITORINFO = unsafe { zeroed() };
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if unsafe { GetMonitorInfoW(monitor, &mut info) } != 0 {
            let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
            if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) } != 0 {
                dpi_x = 96;
            }
            let rect = info.rcMonitor;
            list.push(Monitor {
                x: rect.left,
                y: rect.top,
                width: (rect.right - rect.left).max(0) as u32,
                height: (rect.bottom - rect.top).max(0) as u32,
                scale: f64::from(dpi_x.max(1)) / 96.0,
            });
        }
        1
    }
    let mut list: Vec<Monitor> = Vec::new();
    // SAFETY: the callback only touches `list` while this call runs.
    unsafe { EnumDisplayMonitors(null_mut(), null(), Some(each), &mut list as *mut Vec<Monitor> as LPARAM) };
    list
}

/// The screen inside `monitor` as RGBA rows, top to bottom.
pub fn grab(monitor: &Monitor) -> Option<Vec<u8>> {
    let (width, height) = (monitor.width as i32, monitor.height as i32);
    if width <= 0 || height <= 0 {
        return None;
    }
    // SAFETY: plain GDI calls on objects created and released here.
    unsafe {
        let screen = GetDC(null_mut());
        if screen.is_null() {
            return None;
        }
        let memory = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let previous = SelectObject(memory, bitmap);
        let copied = BitBlt(memory, 0, 0, width, height, screen, monitor.x, monitor.y, SRCCOPY | CAPTUREBLT) != 0;
        let mut info: BITMAPINFO = zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // Negative: top-down rows.
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..zeroed()
        };
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        SelectObject(memory, previous);
        let lines = if copied { GetDIBits(memory, bitmap, 0, height as u32, pixels.as_mut_ptr().cast(), &mut info, DIB_RGB_COLORS) } else { 0 };
        DeleteObject(bitmap);
        DeleteDC(memory);
        ReleaseDC(null_mut(), screen);
        if lines != height {
            return None;
        }
        bgra_to_rgba(&mut pixels);
        Some(pixels)
    }
}

/// GDI's BGRX to RGBA, opaque.
pub fn bgra_to_rgba(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
}

/// The visible top-level windows of other apps, front to back.
pub fn windows() -> Vec<WindowFrame> {
    unsafe extern "system" fn each(window: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the Vec passed to EnumWindows below.
        let list = unsafe { &mut *(data as *mut Vec<WindowFrame>) };
        if let Some(frame) = unsafe { frame_of(window) } {
            list.push(frame);
        }
        1
    }
    let mut list: Vec<WindowFrame> = Vec::new();
    // SAFETY: the callback only touches `list` while this call runs.
    unsafe { EnumWindows(Some(each), &mut list as *mut Vec<WindowFrame> as LPARAM) };
    list
}

/// The windows worth picking with their titles, front to back (the local
/// API's `windowTitle`).
pub fn titled_windows() -> Vec<(String, WindowFrame)> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowTextLengthW, GetWindowTextW};
    windows()
        .into_iter()
        .map(|frame| {
            let window = frame.handle as HWND;
            // SAFETY: reads the title of a window that existed a moment
            // ago into a buffer of the length asked for; a stale handle
            // reads as empty.
            let title = unsafe {
                let length = GetWindowTextLengthW(window).max(0) as usize;
                let mut buffer = vec![0u16; length + 1];
                let copied = GetWindowTextW(window, buffer.as_mut_ptr(), buffer.len() as i32).max(0) as usize;
                String::from_utf16_lossy(&buffer[..copied.min(length)])
            };
            (title, frame)
        })
        .collect()
}

/// A window worth picking: visible, not minimized, not cloaked (another
/// virtual desktop, a suspended Store app), not a tool window (menus,
/// tooltips, the taskbar) and not Aktar's own (the overlay).
unsafe fn frame_of(window: HWND) -> Option<WindowFrame> {
    // SAFETY: every call only reads the window's state.
    unsafe {
        if IsWindowVisible(window) == 0 || IsIconic(window) != 0 {
            return None;
        }
        if GetWindowLongW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0 {
            return None;
        }
        let mut process = 0u32;
        GetWindowThreadProcessId(window, &mut process);
        if process == GetCurrentProcessId() {
            return None;
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(window, DWMWA_CLOAKED as u32, (&mut cloaked as *mut u32).cast(), size_of::<u32>() as u32) == 0 && cloaked != 0 {
            return None;
        }
        let mut rect: RECT = zeroed();
        if DwmGetWindowAttribute(window, DWMWA_EXTENDED_FRAME_BOUNDS as u32, (&mut rect as *mut RECT).cast(), size_of::<RECT>() as u32) != 0
            && GetWindowRect(window, &mut rect) == 0
        {
            return None;
        }
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        (width > 1 && height > 1).then_some(WindowFrame { x: rect.left, y: rect.top, width, height, handle: window as isize })
    }
}

/// Scrolling capture: the screen inside a rectangle (physical pixels of
/// the virtual screen) as RGBA rows.
pub fn grab_rect(x: i32, y: i32, width: u32, height: u32) -> Option<Vec<u8>> {
    grab(&Monitor { x, y, width, height, scale: 1.0 })
}

/// Keeps a window (the scrolling capture's toolbar) out of screen
/// captures, Aktar's own included (Windows 10 2004 and later; earlier ones
/// refuse it and the window stays in).
pub fn exclude_from_capture(hwnd: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE};
    // SAFETY: only changes how the window is captured; a stale handle fails.
    unsafe { SetWindowDisplayAffinity(hwnd as HWND, WDA_EXCLUDEFROMCAPTURE) != 0 }
}

/// Auto-scroll: one wheel notch (down, or right) over the point, with the
/// pointer moved there first so the window under it gets it.
pub fn scroll_wheel(x: i32, y: i32, horizontal: bool) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_WHEEL, MOUSEINPUT};
    use windows_sys::Win32::UI::WindowsAndMessaging::SetCursorPos;
    /// One notch (WHEEL_DELTA).
    const NOTCH: i32 = 120;
    // Negative is down for the wheel; positive is right for the tilt wheel.
    let (flags, delta) = if horizontal { (MOUSEEVENTF_HWHEEL, NOTCH) } else { (MOUSEEVENTF_WHEEL, -NOTCH) };
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: delta as u32, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    };
    // SAFETY: plain input calls with a valid INPUT array of one.
    unsafe {
        SetCursorPos(x, y);
        SendInput(1, &input, size_of::<INPUT>() as i32) == 1
    }
}
