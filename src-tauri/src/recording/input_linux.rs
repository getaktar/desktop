//! Linux: clicks, the pointer and keys for what's drawn into a recording
//! (docs/recording-tools.md, part 2) from XInput2's raw events on X11,
//! read on a thread of their own. Wayland has no global input, so none of
//! it is offered there. The cameras for the webcam bubble come from
//! GStreamer's device monitor, and the bubble's WebKitGTK view gets media
//! streams turned on (WebKitGTK has them off and never asks).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;

use gstreamer as gst;
use gstreamer::prelude::*;
use x11rb::connection::Connection;
use x11rb::protocol::xinput::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{ConnectionExt as _, KeyButMask};
use x11rb::protocol::Event;

use super::gst_linux;
use super::keys::{self, Modifiers};
use super::tools::Input;

/// The reading thread; dropping it stops it.
pub struct Hook {
    stop: Arc<AtomicBool>,
}

impl Drop for Hook {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

pub fn start(sender: Sender<Input>, keys: bool) -> Result<Hook, String> {
    if crate::linux::is_wayland() {
        return Err("Wayland has no global input".into());
    }
    let error = |error: &dyn std::fmt::Display| error.to_string();
    let (connection, screen) = x11rb::connect(None).map_err(|e| error(&e))?;
    let root = connection.setup().roots[screen].root;
    connection.xinput_xi_query_version(2, 0).map_err(|e| error(&e))?.reply().map_err(|e| error(&e))?;
    let mut mask = xinput::XIEventMask::RAW_BUTTON_PRESS | xinput::XIEventMask::RAW_MOTION;
    if keys {
        mask |= xinput::XIEventMask::RAW_KEY_PRESS;
    }
    connection
        .xinput_xi_select_events(root, &[xinput::EventMask { deviceid: xinput::Device::ALL_MASTER.into(), mask: vec![mask] }])
        .map_err(|e| error(&e))?
        .check()
        .map_err(|e| error(&e))?;
    // The keyboard's keysyms, read once.
    let setup = connection.setup();
    let (first, last) = (setup.min_keycode, setup.max_keycode);
    let mapping = connection.get_keyboard_mapping(first, last - first + 1).map_err(|e| error(&e))?.reply().map_err(|e| error(&e))?;
    let per_keycode = usize::from(mapping.keysyms_per_keycode).max(1);
    let keysyms = mapping.keysyms;
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    std::thread::spawn(move || {
        let pointer = |connection: &x11rb::rust_connection::RustConnection| connection.query_pointer(root).ok().and_then(|cookie| cookie.reply().ok());
        while !stopping.load(Ordering::SeqCst) {
            let event = match connection.poll_for_event() {
                Ok(Some(event)) => event,
                Ok(None) => {
                    std::thread::sleep(Duration::from_millis(8));
                    continue;
                }
                Err(_) => return,
            };
            let input = match event {
                Event::XinputRawButtonPress(press) if press.detail == 1 || press.detail == 3 => {
                    let Some(place) = pointer(&connection) else { continue };
                    Input::Down { x: i32::from(place.root_x), y: i32::from(place.root_y), right: press.detail == 3 }
                }
                Event::XinputRawMotion(_) => {
                    let Some(place) = pointer(&connection) else { continue };
                    Input::Move { x: i32::from(place.root_x), y: i32::from(place.root_y) }
                }
                Event::XinputRawKeyPress(press) => {
                    let Some(place) = pointer(&connection) else { continue };
                    let index = (press.detail as usize).saturating_sub(usize::from(first)) * per_keycode;
                    let Some(key) = keysyms.get(index).and_then(|keysym| keys::x11_key(*keysym)) else { continue };
                    let state = place.mask;
                    let modifiers = Modifiers {
                        ctrl: state.contains(KeyButMask::CONTROL),
                        alt: state.contains(KeyButMask::MOD1),
                        shift: state.contains(KeyButMask::SHIFT),
                        meta: state.contains(KeyButMask::MOD4),
                    };
                    Input::Key { modifiers, key }
                }
                _ => continue,
            };
            if sender.send(input).is_err() {
                return;
            }
        }
    });
    Ok(Hook { stop })
}

/// The cameras' names, from GStreamer's device monitor.
pub fn cameras() -> Vec<String> {
    if !gst_linux::init() {
        return Vec::new();
    }
    let monitor = gst::DeviceMonitor::new();
    monitor.add_filter(Some("Video/Source"), None);
    if monitor.start().is_err() {
        return Vec::new();
    }
    let devices = monitor.devices();
    monitor.stop();
    let mut names: Vec<String> = devices.into_iter().map(|device| device.display_name().to_string()).filter(|name| !name.is_empty()).collect();
    names.dedup();
    names
}

/// Media streams on for the bubble's view (WebKitGTK has them off).
pub fn allow_camera(window: &tauri::WebviewWindow) {
    let _ = window.with_webview(|webview| {
        use webkit2gtk::{SettingsExt, WebViewExt};
        if let Some(settings) = WebViewExt::settings(&webview.inner()) {
            settings.set_enable_media_stream(true);
        }
    });
}
